// SPDX-License-Identifier: Apache-2.0
//! Edits of a netlist: what each does, what is refused, and random edits
//! undone one by one.

use std::collections::BTreeMap;

use verilox::elab::Direction;
use verilox::netlist::{
    Cell, EditError, Gate, InstanceId, Module, ModuleId, NetBit, NetId, Netlist, Terminal,
};
use verilox::value::Bit;
use verilox::{compile, Sources};

#[allow(clippy::unwrap_used)] // only tests call it
fn read(text: &str) -> Netlist {
    let mut sources = Sources::default();
    sources.texts.push(("top.sv".to_string(), text.to_string()));
    sources.blackbox_unknown = true;
    let compiled = compile(&sources).unwrap();
    assert!(!compiled.has_errors(), "{:?}\n{text}", compiled.diagnostics);
    compiled.netlist().unwrap()
}

fn cell_name(n: &Netlist, cell: &Cell) -> String {
    match cell {
        Cell::Module(id) => n[*id].name.to_string(),
        Cell::Undefined(name) => name.to_string(),
        Cell::Gate(gate) => gate.as_str().to_string(),
        _ => String::new(),
    }
}

/// What a netlist says, without the order of its nets and instances. Pins of
/// cells that are not defined count when they are connected.
fn outline(n: &Netlist) -> BTreeMap<String, Vec<String>> {
    let mut out = BTreeMap::new();
    for (_, m) in n.modules() {
        let bit = |b: &NetBit| match b {
            NetBit::Net(net, k) => format!("{}.{k}", m[*net].name),
            other => format!("{other:?}"),
        };
        let bits = |list: &[NetBit]| list.iter().map(bit).collect::<Vec<_>>().join(" ");
        let mut lines = Vec::new();
        for (_, i) in m.instances() {
            let mut pins: Vec<String> = i
                .pins()
                .filter(|p| !p.bits.is_empty())
                .map(|p| format!("{}={}", p.name, bits(p.bits)))
                .collect();
            pins.sort();
            let parameters = i
                .parameters
                .iter()
                .map(|p| format!("{}={}", p.name, p.value));
            let parameters: Vec<String> = parameters.collect();
            let cell = cell_name(n, &i.cell);
            lines.push(format!("{cell} #{parameters:?} {} {pins:?}", i.name));
        }
        lines.extend(m.nets().map(|(_, n)| format!("net {} {}", n.name, n.width)));
        for a in m.assigns() {
            lines.push(format!("assign {} = {}", bits(&a.target), bits(&a.value)));
        }
        lines.sort();
        for p in m.ports() {
            lines.push(format!("port {} {:?} {}", p.name, p.direction, p.width));
        }
        out.insert(m.name.to_string(), lines);
    }
    out
}

/// The terminals of all bits are all pins, ports and assignments, and logic.
fn check_terminals(m: &Module) {
    let bits = |list: &[NetBit]| list.iter().filter(|b| matches!(b, NetBit::Net(..))).count();
    let pins = m.instances().flat_map(|(_, i)| i.pins());
    let assigns = m.assigns().iter();
    let ports = m.ports().iter().filter(|p| p.net.is_some());
    let expected = pins.map(|p| bits(p.bits)).sum::<usize>()
        + assigns
            .map(|a| bits(&a.target) + bits(&a.value))
            .sum::<usize>()
        + ports.map(|p| p.width as usize).sum::<usize>();
    let mut found = 0;
    for (net, n) in m.nets() {
        for bit in 0..n.width {
            let t = m.terminals(net, bit);
            let loads = t.loads.iter().filter(|l| !t.drivers.contains(l));
            let all = t.drivers.iter().chain(loads).chain(&t.unknown);
            found += all.filter(|t| !matches!(t, Terminal::Logic { .. })).count();
        }
    }
    assert_eq!(found, expected, "{}", m.name);
}

/// Every net knows the pins that are on it, and only those.
#[allow(clippy::unwrap_used)] // only tests call it
fn check(n: &Netlist) {
    for (id, m) in n.modules() {
        assert_eq!(n.module(&m.name), Some(id));
        let mut from_pins = Vec::new();
        for (id, i) in m.instances() {
            assert_eq!(m.instance(&i.name), Some(id));
            if let Cell::Module(cell) = i.cell {
                let pins: Vec<_> = i.pins().map(|p| (p.name, p.bits.len())).collect();
                let ports = n[cell].ports().iter();
                let ports: Vec<_> = ports.map(|p| (&*p.name, p.width as usize)).collect();
                assert_eq!(pins, ports, "{}", i.name);
            }
            for p in i.pins() {
                for (bit, b) in (0..).zip(p.bits) {
                    if let NetBit::Net(net, k) = *b {
                        assert!(m.nets().any(|(id, n)| id == net && k < n.width));
                        from_pins.push((net, id, p.name, bit, k));
                    }
                }
            }
        }
        let on = |net| {
            let connections = m.connections(net);
            connections.map(move |c| (net, c.instance, c.pin, c.bit, c.net_bit))
        };
        let mut from_nets: Vec<_> = m.nets().flat_map(|(net, _)| on(net)).collect();
        from_pins.sort();
        from_nets.sort();
        assert_eq!(from_pins, from_nets, "{}", m.name);
        check_terminals(m);
        assert!(m.nets().all(|(id, n)| m.net(&n.name) == Some(id)));
        for p in m.ports().iter().filter(|_| !m.is_text()) {
            assert_eq!(*m[p.net.unwrap()].name, *p.name);
        }
    }
}

const DESIGN: &str = "module top(input clk, input [3:0] a, output [3:0] y);
  wire [3:0] n;
  wire t;
  half u0 (.a(a[1:0]), .y(n[1:0]));
  half u1 (.a(a[3:2]), .y(n[3:2]));
  nand g (t, n[0], n[1], a[3]);
  BUF #(.SIZE(2)) b (.A(t), .Y(y[3]));
  DFF r (.C(clk), .D(n[2]), .Q(y[2]));
  assign y[1:0] = {n[3], 1'b0};
endmodule
module half(input [1:0] a, output [1:0] y);
  not (y[0], a[0]);
  buf (y[1], a[1]);
endmodule
module spare(input [1:0] a, output [1:0] y);
  assign y = a;
endmodule
";

#[test]
fn built_in_gates_are_instances() {
    let n = read(DESIGN);
    let top = &n[n.module("top").unwrap()];
    let g = &top[top.instance("g").unwrap()];
    assert_eq!(g.cell, Cell::Gate(Gate::Nand));
    let pins: Vec<_> = g.pins().map(|p| (p.name, p.direction)).collect();
    let (output, input) = (Some(Direction::Out), Some(Direction::In));
    assert_eq!(
        pins,
        [("0", output), ("1", input), ("2", input), ("3", input)]
    );
    let text = n.verilog();
    assert!(text.contains("  nand g(t, n[0], n[1], a[3]);\n"), "{text}");
    assert!(text.contains("  not gate_1(y[0], a[0]);\n"), "{text}");
    assert_eq!(outline(&read(&text)), outline(&n));
}

#[test]
fn gates_keep_their_attributes() {
    let n = read(
        "module top(input a, output y, z, w);
  (* keep, src = \"a.v:1\", keep = 8'h0f *) not g (y, a), h (z, a);
  leaf #(2) l (.a(a), .y(w));
endmodule
module leaf #(parameter P = 1) (input a, output y); (* size = P *) not (y, a); endmodule",
    );
    let text = n.verilog();
    for gate in ["g(y, a)", "h(z, a)"] {
        let line = format!("  (* src = \"a.v:1\", keep = 8'h0f *)\n  not {gate};\n");
        assert!(text.contains(&line), "{text}");
    }
    // The value names a parameter.
    let leaf = &n[n.module("leaf").unwrap()];
    let logic: Vec<String> = leaf.logic().collect();
    assert_eq!(logic, ["(* size = P *) not (y, a);"]);
}

#[test]
fn gates_with_a_strength_or_a_delay_are_logic() {
    for gate in [
        "and #2 (y, a, b)",
        "and (strong0, weak1) (y, a, b)",
        "bufif1 (y, a, b)",
    ] {
        let n = read(&format!(
            "module top(input a, b, output y); {gate}; endmodule"
        ));
        let top = &n[n.tops()[0]];
        assert_eq!(top.instances().count(), 0, "{gate}");
        assert_eq!(top.logic().len(), 1, "{gate}");
    }
}

#[test]
fn a_buffer_goes_between_a_cell_and_its_net() {
    let mut n = read(DESIGN);
    let top = n.module("top").unwrap();
    let r = n[top].instance("r").unwrap();
    let old = n[top][r].pin("D").unwrap().bits.to_vec();
    let net = n.add_net(top, "buffered", 1).unwrap();
    let buffer = n.add_instance(top, "BUF", "fix").unwrap();
    n.connect(top, buffer, "A", &old).unwrap();
    n.connect(top, buffer, "Y", &[NetBit::Net(net, 0)]).unwrap();
    n.connect(top, r, "D", &[NetBit::Net(net, 0)]).unwrap();
    n.set_parameter(top, buffer, "SIZE", Some("3")).unwrap();
    check(&n);
    let text = n.verilog();
    assert!(text.contains("  BUF #(.SIZE(3)) fix(\n    .A(n[2]),\n    .Y(buffered)\n  );\n"));
    assert!(text.contains("    .D(buffered),\n"), "{text}");
    assert_eq!(outline(&read(&text)), outline(&n));
}

#[test]
fn a_cell_is_swapped_for_one_with_the_same_ports() {
    let mut n = read(DESIGN);
    let top = n.module("top").unwrap();
    let find = |n: &Netlist, name| n[top].instance(name).unwrap();
    let (u, g, b) = (find(&n, "u0"), find(&n, "g"), find(&n, "b"));
    n.set_cell(top, u, "spare").unwrap();
    n.set_cell(top, g, "xor").unwrap();
    n.set_cell(top, b, "BUF_X4").unwrap();
    check(&n);
    let text = n.verilog();
    for line in [
        "  spare u0(\n    .a(a[1:0]),",
        "  xor g(t, n[0]",
        "  BUF_X4 #(.SIZE(2)) b(",
    ] {
        assert!(text.contains(line), "{line}\n{text}");
    }
    let before = outline(&n);
    let refused = [
        (n.set_cell(top, u, "nand"), EditError::NoPort("a".into())),
        (n.set_cell(top, g, "not"), EditError::NoPort("1".into())),
        (
            n.set_cell(top, b, "spare"),
            EditError::Parameters("b".into()),
        ),
        (
            n.set_cell(top, find(&n, "r"), "half"),
            EditError::NoPort("C".into()),
        ),
        (
            n.set_cell(top, u, "top"),
            EditError::Recursive("top".into()),
        ),
    ];
    for (result, error) in refused {
        assert_eq!(result, Err(error));
    }
    assert_eq!(outline(&n), before);
}

#[test]
fn ports_change_in_every_instance() {
    let mut n = read(DESIGN);
    let (top, half) = (n.module("top").unwrap(), n.module("half").unwrap());
    n.rename_port(half, "a", "in").unwrap();
    n.add_port(half, "en", Direction::In, 1).unwrap();
    n.rename_module(half, "pair").unwrap();
    check(&n);
    let text = n.verilog();
    let u1 = "  pair u1(\n    .\\in (a[3:2]),\n    .y(n[3:2]),\n    .en()\n  );\n";
    let u1 = u1.replace("\\in ", "in");
    assert!(text.contains(&u1), "{text}");
    n.remove_port(half, "y").unwrap();
    check(&n);
    assert!(n[half].net("y").is_some());
    assert!(!n[top]
        .connections(n[top].net("n").unwrap())
        .any(|c| c.pin == "y"));
}

#[test]
fn a_netlist_is_made_from_nothing() {
    let mut n = Netlist::new();
    let inverter = n.add_module("inverter").unwrap();
    let a = n.add_port(inverter, "a", Direction::In, 1).unwrap();
    let y = n.add_port(inverter, "y", Direction::Out, 1).unwrap();
    let g = n.add_instance(inverter, "not", "g").unwrap();
    n.connect(inverter, g, "0", &[NetBit::Net(y, 0)]).unwrap();
    n.connect(inverter, g, "1", &[NetBit::Net(a, 0)]).unwrap();
    let top = n.add_module("top").unwrap();
    let u = n.add_instance(top, "inverter", "u").unwrap();
    n.connect(top, u, "a", &[NetBit::Const(Bit::One)]).unwrap();
    let w = n.add_port(top, "w", Direction::Out, 2).unwrap();
    n.connect(top, u, "y", &[NetBit::Net(w, 1)]).unwrap();
    n.add_assign(top, &[NetBit::Net(w, 0)], &[NetBit::Const(Bit::Zero)])
        .unwrap();
    check(&n);
    assert_eq!(n.tops(), [top]);
    let expected = "module inverter(
  input a,
  output y
);
  not g(y, a);
endmodule

module top(
  output [1:0] w
);
  assign w[0] = 1'b0;
  inverter u(
    .a(1'b1),
    .y(w[1])
  );
endmodule
";
    assert_eq!(n.verilog(), expected);
    assert_eq!(outline(&read(expected)), outline(&n));
}

#[test]
fn open_terminals_of_a_gate_get_a_wire_or_z() {
    let mut n = Netlist::new();
    let m = n.add_module("m").unwrap();
    n.add_instance(m, "buf", "g").unwrap();
    let text = n.verilog();
    assert!(
        text.contains("  wire [0:0] open_1;\n  buf g(open_1, 1'bz);\n"),
        "{text}"
    );
    read(&text);
}

#[test]
fn edits_that_break_a_rule_are_refused() {
    let mut n = read(DESIGN);
    let (top, half) = (n.module("top").unwrap(), n.module("half").unwrap());
    let net = |name| n[top].net(name).unwrap();
    let (t, bus, y) = (net("t"), net("n"), net("y"));
    let instance = |name| n[top].instance(name).unwrap();
    let (u, g, b) = (instance("u0"), instance("g"), instance("b"));
    let before = outline(&n);
    let one = NetBit::Const(Bit::One);
    let taken = |name: &str| EditError::Taken(name.to_string());
    let invalid = |name: &str| EditError::InvalidName(name.to_string());
    let refused: Vec<(Result<(), EditError>, EditError)> = vec![
        (n.add_net(top, "t", 1).map(drop), taken("t")),
        (n.add_net(top, "u0", 1).map(drop), taken("u0")),
        (n.add_net(top, "a b", 1).map(drop), invalid("a b")),
        (n.add_net(top, "", 1).map(drop), invalid("")),
        (n.remove_net(top, t), EditError::InUse("t".into())),
        (n.remove_net(top, y), EditError::InUse("y".into())),
        (n.rename_net(top, y, "z"), EditError::InUse("y".into())),
        (n.rename_net(top, t, "g"), taken("g")),
        (n.rename_instance(top, g, "t"), taken("t")),
        (n.add_module("half").map(drop), taken("half")),
        (n.add_module("DFF").map(drop), taken("DFF")),
        (n.add_module("nand").map(drop), taken("nand")),
        (n.remove_module(half), EditError::InUse("half".into())),
        (
            n.add_instance(half, "top", "x").map(drop),
            EditError::Recursive("top".into()),
        ),
        (
            n.add_instance(top, "top", "x").map(drop),
            EditError::Recursive("top".into()),
        ),
        (
            n.connect(top, u, "b", &[one]),
            EditError::NoPort("b".into()),
        ),
        (n.connect(top, u, "y", &[one, one]), EditError::NotNet),
        (n.connect(top, g, "0", &[one]), EditError::NotNet),
        (
            n.connect(top, g, "5", &[one]),
            EditError::NoPort("5".into()),
        ),
        (
            n.connect(top, b, "A", &[NetBit::Net(bus, 4)]),
            EditError::Missing,
        ),
        (n.disconnect(top, b, "Z"), EditError::NoPort("Z".into())),
        (
            n.set_parameter(top, u, "W", Some("1")),
            EditError::Parameters("u0".into()),
        ),
        (n.add_assign(top, &[one], &[one]), EditError::NotNet),
        (n.remove_assign(top, 1), EditError::Missing),
        (n.rename_port(half, "a", "y"), taken("y")),
        (
            n.add_port(half, "a", Direction::In, 2).map(drop),
            taken("a"),
        ),
    ];
    for (k, (result, error)) in refused.into_iter().enumerate() {
        assert_eq!(result, Err(error), "{k}");
    }
    for (bits, expected, found) in [(vec![one], 2, 1), (vec![one; 3], 2, 3)] {
        let error = n.connect(top, u, "a", &bits).unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("{found} bits given for {expected}")
        );
    }
    for value in ["", "1)", "1), .q(2", "1 // x", "`X", "a;"] {
        let error = n.set_parameter(top, b, "SIZE", Some(value)).unwrap_err();
        assert_eq!(error, EditError::InvalidValue(value.into()), "{value}");
    }
    assert_eq!(outline(&n), before);
    check(&n);
}

#[test]
fn removed_things_stay_removed() {
    let mut n = read(DESIGN);
    let top = n.module("top").unwrap();
    let g = n[top].instance("g").unwrap();
    n.remove_instance(top, g).unwrap();
    assert_eq!(n.remove_instance(top, g), Err(EditError::Missing));
    assert_eq!(n.connect(top, g, "0", &[]), Err(EditError::Missing));
    assert_eq!(n[top].instance("g"), None);
    assert_eq!(&*n[top][g].name, "g");
    let spare = n.module("spare").unwrap();
    n.remove_module(spare).unwrap();
    assert_eq!(n.add_net(spare, "x", 1), Err(EditError::Missing));
    assert!(!n.verilog().contains("spare"));
    check(&n);
}

#[test]
fn what_text_names_keeps_its_name() {
    let mut n = read(
        "module top(input clk, input logic more = 1'b1, output reg y, output z);
  sub u (.a(clk), .b());
  always @(posedge clk) y <= u.inner;
  other v (.a(clk), .z(z));
endmodule
module sub(input a, output b);
  wire inner, free;
  INV i (.A(a), .Y(inner));
endmodule
module other(input a, output z);
  assign z = a;
endmodule
",
    );
    let find = |name| n.module(name).unwrap();
    let (top, sub, other) = (find("top"), find("sub"), find("other"));
    let inner = n[sub].net("inner").unwrap();
    let free = n[sub].net("free").unwrap();
    let named = |name: &str| Err(EditError::NamedInText(name.to_string()));
    assert_eq!(n.rename_net(sub, inner, "x"), named("inner"));
    assert_eq!(n.rename_port(other, "a", "x"), named("a"));
    assert_eq!(n.remove_port(other, "a"), named("a"));
    assert_eq!(n.rename_module(other, "x"), named("other"));
    assert_eq!(
        n.remove_module(other),
        Err(EditError::InUse("other".into()))
    );
    assert_eq!(
        n.rename_module(top, "x"),
        Err(EditError::Text("top".into()))
    );
    assert_eq!(n.add_net(top, "x", 1), Err(EditError::Text("top".into())));
    n.rename_net(sub, free, "x").unwrap();
    n.add_port(other, "more", Direction::In, 1).unwrap();
    check(&n);
    read(&n.verilog());
}

const LOADS: &str = "module top(input a, output y, output z, inout pad);
  wire n;
  not g (n, a);
  buf h (y, n);
  buf k (z, n);
  CELL c (.A(n), .P(pad));
  assign pad = n;
endmodule
";

fn names(m: &Module, list: &[Terminal]) -> Vec<String> {
    let name = |t: &Terminal| match t {
        Terminal::Port { name, bit } => format!("{name}[{bit}]"),
        Terminal::Pin { instance, pin, .. } => format!("{}.{pin}", m[*instance].name),
        Terminal::AssignTarget { index, .. } => format!("target {index}"),
        Terminal::AssignValue { index, .. } => format!("value {index}"),
        _ => String::new(),
    };
    let mut names: Vec<String> = list.iter().map(name).collect();
    names.sort();
    names
}

#[test]
fn drivers_and_loads_of_a_net() {
    let mut n = read(LOADS);
    let top = n.module("top").unwrap();
    let on = |n: &Netlist, net: &str| {
        let m = &n[top];
        let t = m.terminals(m.net(net).unwrap(), 0);
        [
            names(m, &t.drivers).join(" "),
            names(m, &t.loads).join(" "),
            names(m, &t.unknown).join(" "),
        ]
    };
    assert_eq!(on(&n, "n"), ["g.0", "h.1 k.1 value 0", "c.A"]);
    assert_eq!(on(&n, "a"), ["a[0]", "g.1", ""]);
    assert_eq!(on(&n, "y"), ["h.0", "y[0]", ""]);
    assert_eq!(on(&n, "pad"), ["pad[0] target 0", "pad[0]", "c.P"]);
    n.set_direction("CELL", "A", Direction::In).unwrap();
    n.set_direction("CELL", "P", Direction::InOut).unwrap();
    assert_eq!(on(&n, "n"), ["g.0", "c.A h.1 k.1 value 0", ""]);
    assert_eq!(on(&n, "pad"), ["c.P pad[0] target 0", "c.P pad[0]", ""]);
    let other = n.add_instance(top, "CELL", "d").unwrap();
    n.disconnect(top, n[top].instance("c").unwrap(), "A")
        .unwrap();
    n.connect(top, other, "A", &[NetBit::Const(Bit::One)])
        .unwrap();
    assert_eq!(
        n[top][other].pin("A").unwrap().direction,
        Some(Direction::In)
    );
    let refused = n.set_direction("CELL", "A", Direction::Out);
    assert_eq!(refused, Err(EditError::NotNet));
    let refused = n.set_direction("top", "a", Direction::In);
    assert_eq!(refused, Err(EditError::Defined("top".into())));
    check(&n);
}

fn load(n: &Netlist, m: ModuleId, net: &str) -> Vec<Terminal> {
    let net = n[m].net(net);
    net.map_or(Vec::new(), |net| n[m].terminals(net, 0).loads)
}

#[test]
fn a_buffer_takes_the_loads_it_is_given() {
    let mut n = read(LOADS);
    let top = n.module("top").unwrap();
    let before = outline(&n);
    let c = n[top].instance("c").unwrap();
    let h = n[top].instance("h").unwrap();
    let pin = |instance, pin: &str| Terminal::Pin {
        instance,
        pin: pin.into(),
        bit: 0,
    };
    let fix = n.add_instance(top, "BUF", "fix").unwrap();
    let loads = [
        pin(c, "A"),
        pin(h, "1"),
        Terminal::AssignValue { index: 0, bit: 0 },
    ];
    let new = n.insert_buffer(top, &loads, fix, "A", "Y").unwrap();
    assert_eq!(&*n[top][new].name, "fix_Y");
    check(&n);
    let text = n.verilog();
    for line in [
        "  not g(n, a);",
        "  buf h(y, fix_Y);",
        "  buf k(z, n);",
        "  assign pad = fix_Y;",
        "    .A(fix_Y),",
        "  BUF fix(\n    .A(n),\n    .Y(fix_Y)\n  );",
    ] {
        assert!(text.contains(line), "{line}\n{text}");
    }
    n.remove_buffer(top, fix, "A", "Y").unwrap();
    check(&n);
    assert_eq!(outline(&n), before);
}

#[test]
fn a_buffer_in_front_of_a_port_takes_the_driver() {
    let mut n = read(LOADS);
    let top = n.module("top").unwrap();
    let before = outline(&n);
    let fix = n.add_instance(top, "buf", "fix").unwrap();
    n.insert_buffer(top, &load(&n, top, "y"), fix, "1", "0")
        .unwrap();
    check(&n);
    let text = n.verilog();
    assert!(text.contains("  buf h(fix_0, n);\n"), "{text}");
    assert!(text.contains("  buf fix(y, fix_0);\n"), "{text}");
    n.remove_buffer(top, fix, "1", "0").unwrap();
    check(&n);
    assert_eq!(outline(&n), before);
}

#[test]
fn a_buffer_that_cannot_go_becomes_an_assignment() {
    let mut n = read(
        "module top(input a, output y, z, w, output reg q);
  sub u (.a(a), .y(y), .z(z), .w(w));
  always @* q = u.kept;
endmodule
module sub(input a, output y, z, w);
  wire kept;
  buf b0 (y, a);
  buf b1 (z, 1'b1);
  buf b2 (kept, a);
  not i (w, kept);
endmodule
",
    );
    let sub = n.module("sub").unwrap();
    for name in ["b0", "b1", "b2"] {
        let b = n[sub].instance(name).unwrap();
        n.remove_buffer(sub, b, "1", "0").unwrap();
        check(&n);
    }
    let text = n.verilog();
    for line in ["assign y = a;", "assign z = 1'b1;", "assign kept = a;"] {
        assert!(text.contains(line), "{line}\n{text}");
    }
    read(&text);
}

#[test]
fn a_buffer_of_a_constant_leaves_the_constant() {
    let mut n =
        read("module top(output y); wire t; BUF b (.A(1'b0), .Y(t)); not g (y, t); endmodule");
    let top = n.module("top").unwrap();
    let b = n[top].instance("b").unwrap();
    n.remove_buffer(top, b, "A", "Y").unwrap();
    check(&n);
    assert_eq!(n[top].net("t"), None);
    assert!(n.verilog().contains("not g(y, 1'b0);"));
}

#[test]
fn buffers_that_would_change_the_logic_are_refused() {
    let mut n = read(
        "module top(input a, b, e, output y, z, inout p);
  wire t, u, v;
  buf b0 (t, a);
  buf b1 (t, b);
  not g (y, t);
  buf b2 (u, v, a);
  and h (z, u, v);
  buf b3 (p, a);
  half m (.a({a, b}), .y());
  other o (.a(a), .y());
endmodule
module half(input [1:0] a, output [1:0] y); endmodule
module other(input a, output y); endmodule
",
    );
    let top = n.module("top").unwrap();
    let find = |n: &Netlist, name| n[top].instance(name).unwrap();
    let before = outline(&n);
    let [b0, b2, b3, m, o] = ["b0", "b2", "b3", "m", "o"].map(|name| find(&n, name));
    let driver = |name: &str| EditError::Driver(name.to_string());
    let no_port = |name: &str| EditError::NoPort(name.to_string());
    let wide = EditError::InUse("1".into());
    assert_eq!(n.remove_buffer(top, b0, "1", "0"), Err(driver("b1.0")));
    assert_eq!(n.remove_buffer(top, b2, "2", "0"), Err(wide));
    assert_eq!(n.remove_buffer(top, b3, "1", "0"), Err(driver("p")));
    assert_eq!(n.remove_buffer(top, b0, "0", "1"), Err(no_port("0")));
    assert_eq!(n.remove_buffer(top, b0, "1", "5"), Err(no_port("5")));
    let error = n.remove_buffer(top, m, "a", "y").unwrap_err();
    assert_eq!(error.to_string(), "2 bits given for 1");
    let on_t = load(&n, top, "t");
    let on_u = load(&n, top, "u");
    let both = [on_t.clone(), on_u].concat();
    let drivers = n[top].terminals(n[top].net("t").unwrap(), 0).drivers;
    let gone = Terminal::AssignValue { index: 7, bit: 0 };
    let mut insert = |loads: &[Terminal], id| n.insert_buffer(top, loads, id, "a", "y").map(drop);
    assert_eq!(insert(&on_t, o), Err(EditError::InUse("a".into())));
    n.disconnect(top, o, "a").unwrap();
    let mut insert = |loads: &[Terminal], id| n.insert_buffer(top, loads, id, "a", "y").map(drop);
    assert_eq!(insert(&[], o), Err(EditError::Missing));
    assert_eq!(insert(&[gone], o), Err(EditError::Missing));
    assert_eq!(insert(&both, o), Err(EditError::OtherNet("h.1".into())));
    assert_eq!(insert(&drivers[..1], o), Err(driver("b0.0")));
    n.connect(top, o, "a", &n[top].bits(n[top].net("a").unwrap()))
        .unwrap();
    assert_eq!(outline(&n), before);
    check(&n);
}

#[test]
fn buffers_on_every_net_come_off_again() {
    for text in [DESIGN, LOADS] {
        for seed in 1..=40 {
            let mut r = Random(0x9E37_79B9_7F4A_7C15_u64.wrapping_mul(seed));
            let mut n = read(text);
            for (pin, direction) in [
                ("A", Direction::In),
                ("C", Direction::In),
                ("D", Direction::In),
                ("Y", Direction::Out),
                ("Q", Direction::Out),
            ] {
                for cell in ["BUF", "DFF", "CELL"] {
                    n.set_direction(cell, pin, direction).unwrap();
                }
            }
            let before = outline(&n);
            let mut added = Vec::new();
            for step in 0..40 {
                let modules: Vec<ModuleId> = n.modules().map(|(id, _)| id).collect();
                let m = r.pick(&modules).unwrap();
                let nets: Vec<_> = n[m].nets().map(|(id, net)| (id, net.width)).collect();
                let Some((net, width)) = r.pick(&nets) else {
                    continue;
                };
                let mut loads = n[m].terminals(net, r.below(width as usize) as u32).loads;
                loads.retain(|_| r.below(3) > 0);
                let (cell, input, output) = [("BUF", "A", "Y"), ("buf", "1", "0")][r.below(2)];
                let id = n.add_instance(m, cell, &format!("x{step}")).unwrap();
                match n.insert_buffer(m, &loads, id, input, output) {
                    Ok(_) => added.push((m, id, input, output)),
                    Err(_) => n.remove_instance(m, id).unwrap(),
                }
                check(&n);
            }
            assert!(added.len() > 5);
            check(&read(&n.verilog()));
            while !added.is_empty() {
                let (m, id, input, output) = added.swap_remove(r.below(added.len()));
                n.remove_buffer(m, id, input, output).unwrap();
                check(&n);
            }
            assert_eq!(outline(&n), before, "seed {seed}");
        }
    }
}

const NESTED: &str = "module top(input a, b, inout pad, output [1:0] y, output z);
  wire \\u.t ;
  pair u (.a({a, b}), .y(y), .pad(pad), .en(1'b1), .more());
  pair v (.a({b, 1'bz}), .y({z, \\u.t }), .pad(), .en(), .more());
endmodule
module pair(input [1:0] a, output [1:0] y, inout pad, input en, output more);
  (* keep *) wire signed [3:2] t;
  leaf l0 (.a(a[0]), .y(t[2]), .en(en));
  leaf l1 (.a(a[1]), .y(t[3]), .en(en));
  assign y = t;
  PAD p (.P(pad), .I(t[2]), .E(en));
  not n (more, a[0]);
endmodule
module leaf(input a, en, output y);
  nand (y, a, en);
endmodule
";

#[test]
fn an_instance_is_replaced_by_what_is_in_it() {
    let mut n = read(NESTED);
    let top = n.module("top").unwrap();
    let (u, v) = (n[top].instance("u").unwrap(), n[top].instance("v").unwrap());
    n.flatten_instance(top, u).unwrap();
    check(&n);
    let text = n.verilog();
    for line in [
        "  (* keep *)\n  wire signed [3:2] \\u.t_1 ;\n",
        "  leaf \\u.l0 (\n    .a(b),\n    .en(1'b1),\n    .y(\\u.t_1 [2])\n  );",
        "  assign y = \\u.t_1 ;",
        "    .P(pad),",
        "  wire [0:0] open_1;\n",
        "  not \\u.n (open_1, b);",
    ] {
        assert!(text.contains(line), "{line}\n{text}");
    }
    assert_eq!(n[top].instance("u"), None);
    n.flatten_instance(top, v).unwrap();
    check(&n);
    let text = n.verilog();
    for line in [
        "  wire \\v.pad ;",
        "  wire \\v.en ;",
        "    .en(\\v.en )",
        "    .a(1'bz),",
    ] {
        assert!(text.contains(line), "{line}\n{text}");
    }
    check(&read(&text));
    assert_eq!(n.flatten_instance(top, v), Err(EditError::Missing));
}

#[test]
fn a_module_is_flattened_to_its_cells() {
    let mut n = read(NESTED);
    let top = n.module("top").unwrap();
    let (pair, leaf) = (n.module("pair").unwrap(), n.module("leaf").unwrap());
    let before = outline(&n)["pair"].clone();
    n.flatten(top).unwrap();
    check(&n);
    assert_eq!(outline(&n)["pair"], before);
    let mut names: Vec<_> = n[top].instances().map(|(_, i)| &*i.name).collect();
    names.sort_unstable();
    let cells = ["l0.gate_1", "l1.gate_1", "n", "p"];
    let expected = ["u", "v"].map(|i| cells.map(|c| format!("{i}.{c}")));
    assert_eq!(names, expected.concat());
    assert_eq!(n.tops(), [top, pair]);
    n.keep_only(&[top]).unwrap();
    assert_eq!(n.modules().count(), 1);
    assert_eq!(n.module("leaf"), None);
    assert_eq!(n.keep_only(&[leaf]), Err(EditError::Missing));
    check(&read(&n.verilog()));
}

#[test]
fn a_constant_on_a_driven_port_gets_a_net() {
    let mut n = read(
        "module top(output y); sub u (.p(1'b1), .y(y)); endmodule
module sub(inout p, output y); buf b (y, p); BIDI i (.P(p)); endmodule",
    );
    let top = n.module("top").unwrap();
    n.flatten(top).unwrap();
    check(&n);
    let text = n.verilog();
    for line in ["  assign \\u.p = 1'b1;", "  buf \\u.b (y, \\u.p );"] {
        assert!(text.contains(line), "{line}\n{text}");
    }
}

#[test]
fn every_instance_gets_its_own_module() {
    let mut n = read(NESTED);
    let top = n.module("top").unwrap();
    let mut one = n.clone();
    n.uniquify(top).unwrap();
    check(&n);
    let of = |n: &Netlist, m: &str, i: &str| {
        let m = &n[n.module(m).unwrap()];
        cell_name(n, &m[m.instance(i).unwrap()].cell)
    };
    assert_eq!([of(&n, "top", "u"), of(&n, "top", "v")], ["pair", "pair_1"]);
    let leaves = [
        ("pair", "l0"),
        ("pair", "l1"),
        ("pair_1", "l0"),
        ("pair_1", "l1"),
    ];
    let mut leaves = leaves.map(|(m, i)| of(&n, m, i)).to_vec();
    assert_eq!(leaves[0], "leaf");
    leaves.sort();
    leaves.dedup();
    assert_eq!(leaves.len(), 4);
    assert_eq!(n.modules().count(), 7);
    check(&read(&n.verilog()));
    let same = n.verilog();
    n.uniquify(top).unwrap();
    assert_eq!(n.verilog(), same);

    let v = one[top].instance("v").unwrap();
    let copy = one.make_unique(top, v).unwrap();
    assert_eq!(&*one[copy].name, "pair_1");
    assert_eq!(one.make_unique(top, v), Ok(copy));
    one.rename_module(copy, "other").unwrap();
    assert_eq!(one.modules().count(), 4);
    check(&one);
}

#[test]
fn what_text_names_is_not_flattened() {
    let design = "module top(input a, output y, z);
  mid u (.a(a), .y(y));
  mid w (.a(a), .y(z));
endmodule
module mid(input a, output y);
  sub s (.a(a), .y());
  other o (.a(a), .y(y));
endmodule
module sub(input a, output y); not (y, a); endmodule
module other(input a, output y); assign y = ~PATH & a; endmodule
";
    let named = |name: &str| Err(EditError::NamedInText(name.to_string()));
    for (path, flat, unique) in [
        ("a", true, Ok(())),
        ("s.y", false, named("mid")),
        ("mid.s.y", false, named("mid")),
    ] {
        let mut n = read(&design.replace("PATH", path));
        let top = n.module("top").unwrap();
        let u = n[top].instance("u").unwrap();
        let before = n.verilog();
        let refused = n.flatten_instance(top, u);
        assert_eq!(refused.is_ok(), flat, "{path}: {refused:?}");
        if !flat {
            assert!(n.flatten(top).is_err(), "{path}");
            assert_eq!(n.verilog(), before);
        }
        let mut n = read(&design.replace("PATH", path));
        assert_eq!(n.uniquify(top), unique, "{path}");
        let mid = n.module("mid").unwrap();
        assert_eq!(n.rename_module(mid, "x"), unique, "{path}");
        check(&read(&n.verilog()));
        let mut n = read(&design.replace("PATH", path));
        if n.flatten(top).is_ok() {
            let text = n.verilog();
            assert!(text.contains("  assign y = ~a & a;"), "{text}");
            check(&read(&text));
        }
    }
}

#[test]
fn only_instances_of_structures_are_flattened() {
    let mut n = read(
        "module top(input a, output x, y, z);
  t u (.a(a), .b(a), .y(x)); C c (.A(a), .Y(y)); not g (z, a);
endmodule
module t(input a, input logic b = 1'b1, output y); assign y = ~a & b; endmodule",
    );
    let top = n.module("top").unwrap();
    let [u, c, g] = ["u", "c", "g"].map(|i| n[top].instance(i).unwrap());
    let undefined = |name: &str| EditError::Undefined(name.to_string());
    assert_eq!(n.flatten_instance(top, u), Err(EditError::Text("t".into())));
    assert_eq!(n.flatten_instance(top, c), Err(undefined("c")));
    assert_eq!(n.flatten_instance(top, g), Err(undefined("g")));
    assert_eq!(n.make_unique(top, u), Err(EditError::Text("t".into())));
    assert_eq!(n.make_unique(top, g), Err(undefined("g")));
    let before = n.verilog();
    n.flatten(top).unwrap();
    n.uniquify(top).unwrap();
    assert_eq!(n.verilog(), before);
}

#[test]
fn a_hierarchy_that_doubles_too_often_is_refused() {
    let mut n = Netlist::new();
    let mut below = "buf".to_string();
    let mut last = None;
    for level in 0..40 {
        let name = format!("m{level}");
        let m = n.add_module(&name).unwrap();
        n.add_instance(m, &below, "a").unwrap();
        n.add_instance(m, &below, "b").unwrap();
        (below, last) = (name, Some(m));
    }
    let top = last.unwrap();
    let large = Err(EditError::TooLarge("m39".into()));
    assert_eq!(n.flatten(top), large);
    assert_eq!(n.uniquify(top), large);
    let small = n.module("m9").unwrap();
    n.uniquify(small).unwrap();
    n.flatten(small).unwrap();
    assert_eq!(n[small].instances().count(), 1024);
    check(&n);
}

struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n.max(1) as u64) as usize
    }

    fn pick<T: Clone>(&mut self, list: &[T]) -> Option<T> {
        let k = self.below(list.len());
        list.get(k).cloned()
    }
}

type Undo = Box<dyn Fn(&mut Netlist) -> Result<(), EditError>>;

/// A name for the undo, since an ID does not come back.
type Pins = Vec<(String, Vec<Option<(String, u32)>>, Vec<NetBit>)>;

fn pins(n: &Netlist, m: ModuleId, i: InstanceId) -> Pins {
    let name = |b: &NetBit| match b {
        NetBit::Net(net, k) => Some((n[m][*net].name.to_string(), *k)),
        _ => None,
    };
    let pins = n[m][i].pins();
    pins.map(|p| {
        (
            p.name.to_string(),
            p.bits.iter().map(name).collect(),
            p.bits.to_vec(),
        )
    })
    .collect()
}

fn restore(n: &mut Netlist, m: ModuleId, i: &str, old: &Pins) -> Result<(), EditError> {
    let id = n[m].instance(i).ok_or(EditError::Missing)?;
    for (pin, names, bits) in old {
        let mut now = Vec::new();
        for (name, bit) in names.iter().zip(bits) {
            now.push(match name {
                Some((net, k)) => NetBit::Net(n[m].net(net).ok_or(EditError::Missing)?, *k),
                None => *bit,
            });
        }
        n.connect(m, id, pin, &now)?;
    }
    Ok(())
}

fn some_bits(n: &Netlist, m: ModuleId, count: usize, r: &mut Random) -> Vec<NetBit> {
    let nets: Vec<(NetId, u32)> = n[m].nets().map(|(id, net)| (id, net.width)).collect();
    let bit = |r: &mut Random| match (r.below(8), r.pick(&nets)) {
        (0, _) | (_, None) => NetBit::Const([Bit::Zero, Bit::One][r.below(2)]),
        (1, _) => NetBit::Open,
        (_, Some((net, width))) => NetBit::Net(net, r.below(width as usize) as u32),
    };
    (0..count).map(|_| bit(r)).collect()
}

/// One random edit and the edit that takes it back, or why it was refused.
#[allow(clippy::unwrap_used)] // only tests call it
fn edit(n: &mut Netlist, step: usize, r: &mut Random) -> Result<Undo, EditError> {
    let modules: Vec<ModuleId> = n.modules().map(|(id, _)| id).collect();
    let m = r.pick(&modules).unwrap();
    let nets: Vec<NetId> = n[m].nets().map(|(id, _)| id).collect();
    let instances: Vec<InstanceId> = n[m].instances().map(|(id, _)| id).collect();
    let fresh = format!("x{step}");
    let cells = [
        "half", "spare", "top", "nand", "buf", "BUF", "DFF", "xor", "not",
    ];
    match r.below(13) {
        0 => {
            n.add_net(m, &fresh, 1 + r.below(4) as u32)?;
            Ok(Box::new(move |n| {
                let id = n[m].net(&fresh).ok_or(EditError::Missing)?;
                n.remove_net(m, id)
            }))
        }
        1 => {
            let id = r.pick(&nets).ok_or(EditError::Missing)?;
            let (old, width) = (n[m][id].name.to_string(), n[m][id].width);
            n.remove_net(m, id)?;
            Ok(Box::new(move |n| n.add_net(m, &old, width).map(drop)))
        }
        2 => {
            let id = r.pick(&nets).ok_or(EditError::Missing)?;
            let old = n[m][id].name.to_string();
            n.rename_net(m, id, &fresh)?;
            Ok(Box::new(move |n| {
                let id = n[m].net(&fresh).ok_or(EditError::Missing)?;
                n.rename_net(m, id, &old)
            }))
        }
        3 => {
            n.add_instance(m, r.pick(&cells).unwrap(), &fresh)?;
            Ok(Box::new(move |n| {
                let id = n[m].instance(&fresh).ok_or(EditError::Missing)?;
                n.remove_instance(m, id)
            }))
        }
        4 => {
            let id = r.pick(&instances).ok_or(EditError::Missing)?;
            let (name, old) = (n[m][id].name.to_string(), pins(n, m, id));
            let cell = cell_name(n, &n[m][id].cell);
            let parameters = n[m][id].parameters.clone();
            n.remove_instance(m, id)?;
            Ok(Box::new(move |n| {
                let id = n.add_instance(m, &cell, &name)?;
                for p in &parameters {
                    n.set_parameter(m, id, &p.name, Some(&p.value))?;
                }
                restore(n, m, &name, &old)
            }))
        }
        5 => {
            let id = r.pick(&instances).ok_or(EditError::Missing)?;
            let old = n[m][id].name.to_string();
            n.rename_instance(m, id, &fresh)?;
            Ok(Box::new(move |n| {
                let id = n[m].instance(&fresh).ok_or(EditError::Missing)?;
                n.rename_instance(m, id, &old)
            }))
        }
        6..=8 => {
            let id = r.pick(&instances).ok_or(EditError::Missing)?;
            let (name, old) = (n[m][id].name.to_string(), pins(n, m, id));
            let (pin, _, bits) = r.pick(&old).ok_or(EditError::Missing)?;
            let bits = some_bits(n, m, bits.len(), r);
            n.connect(m, id, &pin, &bits)?;
            Ok(Box::new(move |n| restore(n, m, &name, &old)))
        }
        9 => {
            let id = r.pick(&instances).ok_or(EditError::Missing)?;
            let name = n[m][id].name.to_string();
            let (cell, old) = (cell_name(n, &n[m][id].cell), pins(n, m, id));
            n.set_cell(m, id, r.pick(&cells).unwrap())?;
            Ok(Box::new(move |n| {
                let id = n[m].instance(&name).ok_or(EditError::Missing)?;
                n.set_cell(m, id, &cell)?;
                restore(n, m, &name, &old)
            }))
        }
        10 => {
            let direction = [Direction::In, Direction::Out, Direction::InOut][r.below(3)];
            n.add_port(m, &fresh, direction, 1 + r.below(3) as u32)?;
            Ok(Box::new(move |n| {
                n.remove_port(m, &fresh)?;
                let id = n[m].net(&fresh).ok_or(EditError::Missing)?;
                n.remove_net(m, id)
            }))
        }
        11 => {
            let ports: Vec<String> = n[m].ports().iter().map(|p| p.name.to_string()).collect();
            let old = r.pick(&ports).ok_or(EditError::Missing)?;
            n.rename_port(m, &old, &fresh)?;
            Ok(Box::new(move |n| n.rename_port(m, &fresh, &old)))
        }
        _ => {
            let count = 1 + r.below(3);
            let (target, value) = (some_bits(n, m, count, r), some_bits(n, m, count, r));
            n.add_assign(m, &target, &value)?;
            Ok(Box::new(move |n| {
                let last = n[m].assigns().len().checked_sub(1);
                n.remove_assign(m, last.ok_or(EditError::Missing)?)
            }))
        }
    }
}

#[test]
fn random_edits_can_be_taken_back() {
    let (mut done, mut refused) = (0, 0);
    for seed in 1..=60 {
        let mut r = Random(0x9E37_79B9_7F4A_7C15_u64.wrapping_mul(seed));
        let mut n = read(DESIGN);
        let mut history = vec![outline(&n)];
        let mut undo = Vec::new();
        for step in 0..60 {
            match edit(&mut n, step, &mut r) {
                Ok(back) => {
                    undo.push(back);
                    history.push(outline(&n));
                    done += 1;
                }
                Err(_) => {
                    assert_eq!(
                        Some(&outline(&n)),
                        history.last(),
                        "seed {seed} step {step}"
                    );
                    refused += 1;
                }
            }
            check(&n);
        }
        let written = read(&n.verilog());
        check(&written);
        for (step, back) in undo.iter().enumerate().rev() {
            assert_eq!(
                Some(&outline(&n)),
                history.get(step + 1),
                "seed {seed} step {step}"
            );
            assert_eq!(back(&mut n), Ok(()), "seed {seed} step {step}");
            check(&n);
        }
        assert_eq!(Some(&outline(&n)), history.first(), "seed {seed}");
    }
    assert!(done > 1500, "{done} edits, {refused} refused");
}
