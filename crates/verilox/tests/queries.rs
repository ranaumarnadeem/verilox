// SPDX-License-Identifier: Apache-2.0
//! Bit-level queries and source input on small designs.

use std::collections::BTreeSet;

use verilox::analysis::{Dataflow, SignalBits};
use verilox::Compiled;

#[allow(clippy::unwrap_used)] // only tests call it
fn compile(text: &str) -> Compiled {
    let mut sources = verilox::Sources::default();
    sources.texts = vec![("t.sv".into(), text.into())];
    let c = verilox::compile(&sources).unwrap();
    assert!(!c.has_errors(), "{:?}", c.diagnostics);
    c
}

#[allow(clippy::unwrap_used)] // only tests call it
fn find(c: &Compiled, text: &str) -> SignalBits {
    SignalBits::find(&c.design, text).unwrap()
}

fn names(c: &Compiled, bits: &[SignalBits]) -> Vec<String> {
    bits.iter().map(|b| b.name(&c.design)).collect()
}

fn fan_in(c: &Compiled, df: &Dataflow, of: &str, stop: &[&str]) -> Vec<String> {
    let stop: BTreeSet<_> = stop.iter().map(|s| find(c, s).signal).collect();
    names(c, &df.fan_in_bits(find(c, of), &stop).bits)
}

fn fan_out(c: &Compiled, df: &Dataflow, of: &str, stop: &[&str]) -> Vec<String> {
    let stop: BTreeSet<_> = stop.iter().map(|s| find(c, s).signal).collect();
    names(c, &df.fan_out_bits(&c.design, find(c, of), &stop))
}

const BUS: &str = "module inv #(W = 1) (input [W-1:0] a, output [W-1:0] y);
  assign y = ~a;
endmodule
module top (input [7:0] a, b, input clk, output [7:0] y, s, output logic [3:0] q);
  wire [15:0] bus = {b, a};
  wire [7:0] n;
  inv #(8) u (.a(bus[11:4]), .y(n));
  assign y = n;
  assign s = a + b;
  always_ff @(posedge clk) q <= n[3:0];
endmodule";

#[test]
fn cones_follow_bits() {
    let c = compile(BUS);
    let df = c.dataflow();
    assert_eq!(fan_in(&c, &df, "top.y[3:0]", &[]), ["top.a[7:4]"]);
    assert_eq!(fan_in(&c, &df, "top.y[4]", &[]), ["top.b[0]"]);
    assert_eq!(fan_in(&c, &df, "top.y[4:3]", &[]), ["top.a[7]", "top.b[0]"]);
    assert_eq!(fan_in(&c, &df, "top.y[4:3]", &["top.n"]), ["top.n[4:3]"]);
    assert_eq!(
        fan_in(&c, &df, "top.s[1]", &[]),
        ["top.a[1:0]", "top.b[1:0]"]
    );
    assert_eq!(fan_in(&c, &df, "top.q[0]", &[]), ["top.a[4]"]);
    assert_eq!(
        fan_out(&c, &df, "top.a[4]", &[]),
        ["top.y[0]", "top.s[7:4]", "top.q[0]"]
    );
    assert_eq!(fan_out(&c, &df, "top.b[7:4]", &[]), ["top.s[7:4]"]);
    assert_eq!(
        fan_out(&c, &df, "top.b[3]", &["top.n"]),
        ["top.s[7:3]", "top.n[7]"]
    );
    assert_eq!(fan_out(&c, &df, "top.clk", &[]), ["top.q"]);
}

#[test]
fn paths_have_the_fewest_drivers() {
    let c = compile(BUS);
    let df = c.dataflow();
    let path = |from, to, registers| -> Option<Vec<String>> {
        let steps = df.path(find(&c, from), find(&c, to), registers)?;
        Some(steps.iter().map(|s| s.bits.name(&c.design)).collect())
    };
    let steps = [
        "top.bus[7]",
        "top.u.a[3]",
        "top.u.y[3]",
        "top.n[3]",
        "top.y[3]",
    ];
    assert_eq!(path("top.a", "top.y[3]", false).unwrap(), steps);
    assert_eq!(path("top.a[7]", "top.y[4]", false), None);
    assert_eq!(path("top.clk", "top.q", true), None);

    let c = compile(
        "module top (input clk, d, output logic q);
           logic r;
           always_ff @(posedge clk) begin r <= d; q <= r; end
         endmodule",
    );
    let df = c.dataflow();
    let (d, q) = (find(&c, "top.d"), find(&c, "top.q"));
    assert_eq!(df.path(d, q, false), None);
    assert_eq!(df.path(d, q, true).unwrap().len(), 2);
}

#[test]
fn bits_have_declared_names() {
    let c = compile(
        "typedef struct packed {logic v; logic [0:3] d;} e_t;
         typedef struct {logic [7:0] w; e_t e[2];} u_t;
         module top (input e_t [3:1] p, input u_t u, input logic [7:0] m [4:7], input x);
         endmodule",
    );
    let same = |text: &str, lsb: u32, width: u32| {
        let bits = find(&c, text);
        assert_eq!((bits.lsb, bits.width), (lsb, width), "{text}");
        assert_eq!(bits.name(&c.design), text);
    };
    same("top.p", 0, 15);
    same("top.p[1]", 0, 5);
    same("top.p[3:2]", 5, 10);
    same("top.p[2].v", 9, 1);
    same("top.p[2].d", 5, 4);
    same("top.p[2].d[3]", 5, 1);
    same("top.p[2].d[1:2]", 6, 2);
    same("top.p[2][4:2]", 7, 3);
    same("top.p{5:4}", 4, 2);
    same("top.m[4]", 24, 8);
    same("top.m[6:7]", 0, 16);
    same("top.m[7][2]", 2, 1);
    same("top.u.w", 10, 8);
    same("top.u.e[1].v", 4, 1);
    same("top.x", 0, 1);
    for wrong in [
        "top",
        "top.z",
        "top.x[0]",
        "top.p[4]",
        "top.p[2].z",
        "top.m[",
        "top.m[7][9]",
        "top.p[3:2].v",
    ] {
        assert_eq!(SignalBits::find(&c.design, wrong), None, "{wrong}");
    }
}

#[test]
fn file_lists_are_read_from_their_folder() {
    let dir = std::env::temp_dir().join(format!("verilox-list-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("rtl/inc")).unwrap();
    let write = |name: &str, text: &str| std::fs::write(dir.join(name), text).unwrap();
    write(
        "rtl/top.v",
        "`include \"w.vh\"\nmodule top (output [`W-1:0] y);\n  cell_x u (y[0]);\nendmodule\n",
    );
    write("rtl/inc/w.vh", "`ifdef WIDE\n`define W `WIDE\n`endif\n");
    write("cells.v", "module cell_x (output y);\nendmodule\n");
    write(
        "all.f",
        "// everything\n-f rtl/rtl.f -v cells.v\n-Wall --top top\n",
    );
    write("rtl/rtl.f", "+incdir+inc +define+WIDE=5\ntop.v\n");
    write("loop.f", "-f loop.f\n");
    let mut sources = verilox::Sources::default();
    sources.read_file_list(dir.join("all.f")).unwrap();
    let c = verilox::compile(&sources).unwrap();
    let own = sources.read_file_list(dir.join("loop.f")).unwrap_err();
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(!c.has_errors(), "{:?}", c.diagnostics);
    assert_eq!(sources.tops, ["top"]);
    assert_eq!(find(&c, "top.y[4:0]").width, 5);
    assert!(own.to_string().contains("includes itself"), "{own}");
}
