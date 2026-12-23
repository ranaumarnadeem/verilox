// SPDX-License-Identifier: Apache-2.0
//! Copying equal instances gives the design that elaborating each one gives.

use verilox_elab::{Design, Options};
use verilox_hir::internal::{self, Input};
use verilox_hir::Library;
use verilox_span::SourceDb;
use verilox_syntax::{parse, preprocess, ParseOptions};
use verilox_testkit::invariants::{copies_match, for_each_active};
use verilox_testkit::modules::modules_match;
use verilox_testkit::pipeline::elaborate_fixture;
use verilox_testkit::Stage;

fn library(text: &str) -> Library {
    let mut db = SourceDb::new();
    let file = db.add("top.sv".to_string(), text.to_string());
    let pp = preprocess(&mut db, file, &Default::default());
    let tree = parse(&db, &pp, &ParseOptions::default());
    assert!(tree.diagnostics.is_empty(), "{:?}", tree.diagnostics);
    internal::library(&[Input {
        file,
        pp: &pp,
        parse: &tree,
        library: false,
    }])
}

fn options() -> Options {
    let mut options = Options::default();
    options.tops = vec!["top".into()];
    options.blackbox_unknown = true;
    options
}

/// Elaborates `text` with and without copying, and without expanding.
#[track_caller]
#[allow(clippy::unwrap_used)] // only tests call it
fn same(text: &str) -> Design {
    let lib = library(text);
    modules_match(&lib, &options()).unwrap();
    copies_match(&lib, &options()).unwrap()
}

#[test]
fn fixtures() {
    for stage in [Stage::Elab, Stage::Dataflow, Stage::Codegen] {
        let problems = for_each_active(stage, |fx| {
            let mut options = Options::default();
            options.tops = fx.directives.top.iter().cloned().collect();
            options.tops.retain(|t| t != "auto");
            options.blackbox_unknown = fx.directives.blackbox;
            copies_match(&elaborate_fixture(fx).lib, &options)
                .map_err(|e| format!("{}:\n{e}", fx.path.display()))?;
            Ok(())
        });
        assert!(problems.is_empty(), "\n{}", problems.join("\n"));
    }
}

#[test]
fn references_into_copies() {
    let d = same(
        "interface bus; logic [3:0] d; logic [1:0] w[3]; endinterface
module leaf (input a, output y); wire n; assign n = ~a; assign y = n; endmodule
module mid (input a, output y);
  wire [3:0] t;
  for (genvar i = 0; i < 4; i++) begin : g
    wire k;
    if (i % 2 == 0) begin : even
      leaf u (a, k);
    end else begin : odd
      leaf u[1:0] ({a, k}, {k, t[i]});
    end
  end
  bus b ();
  assign b.d = {g[0].k, g[2].even.u.n, g[1].odd.u[1].n, g[3].k};
  assign y = ^t;
endmodule
module pair (input a, output y, z); mid m0 (a, y); mid m1 (a, z); endmodule
module top (input a, output [7:0] o);
  pair p0 (a, o[0], o[1]);
  pair p1 (a, o[2], o[3]);
  assign o[4] = p1.m1.g[2].even.u.n;
  assign o[5] = p1.m0.g[3].odd.u[0].n ^ p0.m1.g[1].k;
  assign o[7:6] = p1.m1.b.d[2:1] | p0.m0.b.w[1];
endmodule",
    );
    assert!(d.diagnostics.is_empty(), "{:?}", d.diagnostics);
    assert_eq!(d.instances().len(), 2 * (1 + 2 * 8) + 1);
}

#[test]
fn references_to_instances_above() {
    same(
        "module leaf (output y, z); assign y = mid.s; assign z = u1.s; endmodule
module mid (output y, z); wire s; leaf l0 (y, z); leaf l1 (y, z); endmodule
module other (output y, z); wire s; mid u1 (y, z); mid u2 (y, z); endmodule
module deep #(parameter W = 1) (output y, z);
  wire [W-1:0] s;
  low l (y, z);
endmodule
module low (output y, z); assign y = deep.s; leaf_up u (z); endmodule
module leaf_up (output z); assign z = deep.s; endmodule
module top (output y, z);
  wire s;
  deep #(1) d1 (y, z);
  deep #(2) d2 (y, z);
  mid u1 (y, z);
  mid u2 (y, z);
  other a (y, z);
  other mid (y, z);
endmodule",
    );
}

#[test]
fn implicit_nets_named_like_an_instance_above() {
    same(
        "module leaf (input a, output y); assign y = a; endmodule
module mid (input a, output y); leaf l0 (a, v); leaf l1 (v, y); endmodule
module wrap (input a, output y); mid m (a, y); endmodule
module low (input a); leaf l0 (a, high); leaf l1 (high, t); endmodule
module high (input a); low l (a); endmodule
module top (input a, output [5:0] y);
  mid u (a, y[0]);
  mid v (a, y[1]);
  mid w (a, y[2]);
  wrap x (a, y[3]);
  wrap v2 (a, y[4]);
  low l (a);
  high h (a);
  if (1) begin : g
    wrap v (a, y[5]);
  end
endmodule",
    );
}

#[test]
fn overrides_and_defparams() {
    same(
        "module leaf #(parameter W = 4, localparam L = W) (input [W-1:0] a); endmodule
module old (a); parameter W = 2; parameter V = W + 1; input [W-1:0] a; wire [V-1:0] t; endmodule
module late #(parameter W = 2) (input [7:0] a); wire [W-1:0] t; endmodule
module two (input [7:0] a);
  leaf x (a[3:0]);
  old y (a[1:0]);
  defparam two.x.W = 4, y.V = 5, u0.y.W = 2;
endmodule
module top (input [7:0] a);
  typedef enum logic [3:0] { E = 8 } e_t;
  leaf #(8) l0 (a);
  leaf #(.W(8)) l1 (a);
  leaf #(8'd8) l2 (a);
  leaf #(.W(8), .L(3)) l3 (a);
  leaf #(.W(8), .L(3)) l4 (a);
  leaf #(8, 9, 10) l5 (a);
  leaf #(8, 9, 10) l6 (a);
  leaf #(.Q(1)) l7 (a[3:0]);
  leaf #(.Q(1)) l8 (a[3:0]);
  leaf #(int'(8)) l9 (a);
  leaf #(E) l10 (a);
  late z0 (a);
  late z1 (a);
  defparam z0.W = 3;
  old #(8) o0 (a);
  old #(.W(8)) o1 (a);
  old #(3, 7) o2 (a[2:0]);
  two u0 (a);
  two two (a);
  two u2 (a);
  defparam u2.x.W = 6;
endmodule",
    );
}

#[test]
fn messages_with_the_path_and_open_ports() {
    let d = same(
        "module leaf (input a, b, output y); endmodule
module mid (input a); leaf u (.a(a)); wire t = u.missing; cell_t c (.a(a), .q(t)); endmodule
module top (input a); mid m0 (a); mid m1 (a); mid m2 (); endmodule",
    );
    let paths = d
        .diagnostics
        .iter()
        .filter(|d| d.message.contains("'missing'"));
    assert_eq!(paths.count(), 3);
}

#[test]
fn equal_instances_share_their_lists() {
    let d = same(
        "module leaf #(parameter W = 1) (input [W-1:0] a); wire t; endmodule
module top (input a); leaf u (a); leaf v (a); leaf #(2) w (a); endmodule",
    );
    let leaf = |path| d.find(path).map(|id| &d[id]).unwrap();
    let (u, v, w) = (leaf("top.u"), leaf("top.v"), leaf("top.w"));
    assert!(std::ptr::eq(&*u.ports, &*v.ports));
    assert!(std::ptr::eq(&*u.signals, &*v.signals));
    assert!(std::ptr::eq(&*u.params, &*v.params));
    assert!(!std::ptr::eq(&*u.signals, &*w.signals));
}

#[test]
fn open_ports_inside_copies() {
    same(
        "module leaf (input a, b, output y); endmodule
module mid (input a); leaf u (.a(a)); leaf v (a, , ); endmodule
module top (input a); mid m0 (a); mid m1 (a); endmodule",
    );
}

#[test]
fn types_of_the_same_name() {
    let d = same(
        "module leaf #(parameter type T = logic) (); T x; endmodule
module top ();
  if (1) begin : a typedef logic [3:0] t; leaf #(t) u (); leaf #(t) v (); end
  if (1) begin : b typedef logic [7:0] t; leaf #(t) u (); leaf #(t) v (); end
endmodule",
    );
    let widths: Vec<u32> = d
        .instances()
        .flat_map(|(_, i)| &i.signals)
        .map(|s| s.ty.width())
        .collect();
    assert_eq!(widths, [4, 4, 8, 8]);
}

#[test]
fn recursion() {
    let lib = library(
        "module tree #(parameter D = 4) (input a, output y);
  if (D > 0) begin : g
    wire [1:0] t;
    tree #(D - 1) l (a, t[0]);
    tree #(D - 1) r (a, t[1]);
    assign y = ^t;
  end else assign y = a;
endmodule
module ping (input a); pong p (a); endmodule
module pong (input a); ping p (a); endmodule
module top (input a, output y, z);
  tree t0 (a, y);
  tree #(5) t1 (a, z);
  pong p0 (a);
  ping p1 (a);
  ping p2 (a);
endmodule",
    );
    copies_match(&lib, &options()).unwrap();
}

#[test]
fn copy_that_would_be_too_deep() {
    let run = || {
        let lib = library(
            "module chain #(parameter N = 0) ();
  if (N > 0) chain #(N - 1) u ();
endmodule
module down #(parameter N = 0) ();
  if (N > 0) down #(N - 1) u (); else chain #(200) c ();
endmodule
module top (); chain #(200) c (); down #(40) d0 (); down #(60) d1 (); endmodule",
        );
        let d = copies_match(&lib, &options()).unwrap();
        assert_eq!(d.diagnostics.len(), 1, "{:?}", d.diagnostics);
    };
    std::thread::Builder::new()
        .stack_size(1 << 30)
        .spawn(run)
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn instance_limit() {
    let lib = library(
        "module leaf (input a); endmodule
module mid (input a);
  leaf x (a);
  leaf many[9:0] (a);
  for (genvar i = 0; i < 3; i++) begin : g leaf u (a); end
endmodule
module top (input a); mid m0 (a); mid m1[1:0] (a); mid m2 (a); endmodule",
    );
    for max in 0..80 {
        let mut options = Options::default();
        options.max_instances = Some(max);
        if let Err(e) = copies_match(&lib, &options) {
            panic!("limit {max}:\n{e}");
        }
    }
}
