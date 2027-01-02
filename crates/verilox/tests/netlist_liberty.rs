// SPDX-License-Identifier: Apache-2.0
//! Directions of pins from Liberty files.

use verilox::elab::Direction;
use verilox::netlist::{EditError, LibertyError, Netlist};
use verilox::{compile, Sources};

#[allow(clippy::unwrap_used)] // only tests call it
fn read(text: &str) -> Netlist {
    let mut sources = Sources::default();
    sources.texts.push(("top.v".to_string(), text.to_string()));
    sources.blackbox_unknown = true;
    let compiled = compile(&sources).unwrap();
    assert!(!compiled.has_errors(), "{:?}\n{text}", compiled.diagnostics);
    compiled.netlist().unwrap()
}

/// The direction of each pin of the instances in `top`, as text.
#[allow(clippy::unwrap_used)] // only tests call it
fn pins(n: &Netlist) -> Vec<String> {
    let m = &n[n.module("top").unwrap()];
    let of = |d: Option<Direction>| match d {
        Some(Direction::In) => "in",
        Some(Direction::Out) => "out",
        Some(Direction::InOut) => "inout",
        _ => "?",
    };
    let pins = m.instances().map(|(_, i)| {
        let pins = i.pins().map(|p| format!("{} {}", p.name, of(p.direction)));
        format!("{}: {}", i.name, pins.collect::<Vec<_>>().join(", "))
    });
    pins.collect()
}

const DESIGN: &str = "module top (input clk, a, input [3:0] d, output y, z, output [3:0] q);
  wire n, vdd;
  INV u1 (.A(a), .Y(n), .VDD(vdd), .VSS());
  DFF r1 (.CK(clk), .D(n), .Q(y), .\\Q[1] (z), .IQ());
  RAM m1 (.CLK(clk), .D(d), .Q(q));
  MINE k (.a(a));
  OTHER o (.a(n));
  nand g (z, n, a);
endmodule
module MINE (input a);
endmodule
";

const LIBRARY: &str = r#"/* A library { with a brace in a comment. */
library (small) {
  delay_model : table_lookup;
  define (drive, cell, float);
  voltage_map (VDD, 1.8); // and one more {
  time_unit : "1ns"
  operating_conditions ("tt") { process : 1; temperature : 25 }
  slew : 1.0 +
    0.5;
  lu_table_template (t) { index_1 ("1, 2, \
      3"); }
  cell ("INV") {
    area : 1.5
    pg_pin (VDD) { pg_type : primary_power; direction : "inout"; }
    pg_pin (VSS) { pg_type : primary_ground; }
    pin ("A") { direction : "input"; capacitance : 0.002; }
    pin (Y) {
      direction : output
      function : "!A";
      timing () {
        related_pin : "A";
        cell_rise (t) { values ("0.1, 0.2", \
          "0.3, 0.4"); }
      }
    }
  };
  cell (DFF) {
    ff (IQ, IQN) { clocked_on : "CK"; next_state : "D"; }
    test_cell () { pin (D) { direction : output; } }
    pin (CK, D) { clock : true; direction : input; }
    pin ("Q Q[1]") { direction :
      output; }
    pin (IQ) { direction : internal; }
  }
  type (bus4) { base_type : array; bit_from : 3; bit_to : 0; }
  cell (RAM) {
    memory () { type : ram; address_width : 2; }
    bus (D) { bus_type : bus4; direction : input; pin (D[3:0]) { capacitance : 1; } }
    bus (Q) {
      bus_type : bus4;
      pin (Q[3:2]) { direction : output; }
      pin (Q[1:0]) { direction : output; }
    }
    bundle (C) { members (CLK, "CLKN CE"); direction : input; pin (CE) { direction : output; } }
  }
  cell (MINE) { pin (a) { direction : output; } }
  cell (nand) { pin (0) { direction : input; } }
}
"#;

#[test]
fn a_library_tells_the_directions_of_pins() {
    let mut n = read(DESIGN);
    let before = pins(&n);
    assert_eq!(before[0], "u1: A ?, Y ?, VDD ?, VSS ?");
    n.read_liberty(LIBRARY.as_bytes()).unwrap();
    assert_eq!(
        pins(&n),
        [
            "u1: A in, Y out, VDD inout, VSS ?",
            "r1: CK in, D in, Q out, Q[1] out, IQ ?",
            "m1: CLK in, D in, Q out",
            "o: a ?",
            "k: a in",
            "g: 0 out, 1 in, 2 in",
        ]
    );
    let top = n.module("top").unwrap();
    let on = n[top].terminals(n[top].net("n").unwrap(), 0);
    assert_eq!((on.drivers.len(), on.loads.len()), (1, 2));
    let late = n.add_instance(top, "RAM", "m2").unwrap();
    n.connect(top, late, "CE", &[]).unwrap();
    assert!(pins(&n).contains(&"m2: CE out".to_string()));
}

#[test]
fn a_later_library_adds_to_the_first() {
    let mut n = read(DESIGN);
    n.read_liberty(LIBRARY.as_bytes()).unwrap();
    n.read_liberty(b"library(x){cell(OTHER){pin(a){direction:input}}}")
        .unwrap();
    n.set_direction("INV", "VSS", Direction::InOut).unwrap();
    let after = pins(&n);
    assert_eq!(after[3], "o: a in");
    assert_eq!(after[0], "u1: A in, Y out, VDD inout, VSS inout");
}

#[test]
fn an_output_on_a_constant_is_refused() {
    let mut n = read(
        "module top (output y);
  INV u1 (.A(1'b0), .Y(y));
  INV u2 (.A(y), .Y(1'b1));
endmodule
",
    );
    let before = pins(&n);
    let error = n.read_liberty(LIBRARY.as_bytes()).unwrap_err();
    let LibertyError::Pin {
        cell, pin, error, ..
    } = &error
    else {
        panic!("{error}")
    };
    assert_eq!((&**cell, &**pin), ("INV", "Y"));
    assert_eq!(*error, EditError::NotNet);
    assert_eq!(pins(&n), before);
}

#[test]
fn what_is_no_library_is_refused_with_its_line() {
    let cases = [
        ("", "line 1: expected 'library'"),
        ("module top;\nendmodule\n", "line 1: expected 'library'"),
        ("library (a) {\n  cell (b) {\n", "line 3: expected '}'"),
        ("library (a) {\n  cell (b {\n}}", "line 2: expected ')'"),
        (
            "library (a) {\n  x : \"b;\n}\n",
            "line 2: this text has no end",
        ),
        (
            "library (a) {\n/* x\n}\n",
            "line 2: this comment has no end",
        ),
        ("library (a) { }\n}\n", "line 2: unexpected '}'"),
        (
            "library (a) {\n  table () {\n",
            "line 2: this group has no end",
        ),
    ];
    for (text, expected) in cases {
        let error = Netlist::new().read_liberty(text.as_bytes()).unwrap_err();
        assert_eq!(error.to_string(), expected, "{text:?}");
    }
}

#[test]
fn damaged_libraries_do_not_panic() {
    let text = LIBRARY.as_bytes();
    for end in 0..text.len() {
        let _ = Netlist::new().read_liberty(&text[..end]);
    }
    let mut seed = 1_u32;
    let mut next = |below: usize| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as usize % below
    };
    for _ in 0..4_000 {
        let mut damaged = text.to_vec();
        for _ in 0..1 + next(3) {
            let at = next(damaged.len());
            damaged[at] = b"{}()\"\\/*:;,\n a\xff"[next(15)];
        }
        let _ = Netlist::new().read_liberty(&damaged);
    }
}
