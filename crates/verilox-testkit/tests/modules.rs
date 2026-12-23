// SPDX-License-Identifier: Apache-2.0
//! A design that is not expanded holds what the expanded one holds.

use verilox_analysis::{analyze, process_drivers, Driver, Origin};
use verilox_elab::ir::Stmt;
use verilox_elab::{elaborate, Design, InstanceId, Options};
use verilox_hir::internal::{self, Input};
use verilox_hir::Library;
use verilox_span::SourceDb;
use verilox_syntax::{parse, preprocess, ParseOptions};
use verilox_testkit::invariants::for_each_active;
use verilox_testkit::modules::modules_match;
use verilox_testkit::pipeline::elaborate_fixture;
use verilox_testkit::Stage;

#[test]
fn fixtures() {
    let mut problems = Vec::new();
    for stage in [Stage::Elab, Stage::Dataflow, Stage::Codegen] {
        problems.extend(for_each_active(stage, |fx| {
            let mut options = Options::default();
            options.tops = fx.directives.top.iter().cloned().collect();
            options.tops.retain(|t| t != "auto");
            options.blackbox_unknown = fx.directives.blackbox;
            modules_match(&elaborate_fixture(fx).lib, &options)
                .map_err(|e| format!("== {}:\n{e}", fx.path.display()))?;
            Ok(())
        }));
    }
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}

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

fn unexpanded(tops: &[&str]) -> Options {
    let mut options = Options::default();
    options.tops = tops.iter().map(|t| t.to_string()).collect();
    options.expand = false;
    options
}

fn codes(d: &Design) -> Vec<&'static str> {
    d.diagnostics.iter().map(|d| d.code.as_str()).collect()
}

/// Modules of `d` with the modules their instances refer to.
fn outline(d: &Design) -> Vec<String> {
    let path = |id: InstanceId| d[id].path.as_str();
    d.instances()
        .filter(|(_, i)| i.parent.is_none())
        .map(|(_, i)| {
            let refs = i.children.iter().map(|&c| d[c].module.map_or("?", path));
            format!("{}: {}", i.path, refs.collect::<Vec<_>>().join(" "))
        })
        .collect()
}

const PARAMETERS: &str = "module leaf #(parameter W = 4) (input [W-1:0] a);
  localparam D = W * 2;
  wire [D-1:0] t;
endmodule
module old (a); parameter N = 1; input [N-1:0] a; leaf #(N) u (a); endmodule
module top (input [7:0] a);
  leaf #(8) u0 (a);
  leaf u1 (a[3:0]);
  leaf #(.W(4)) u2 (a[3:0]);
  old #(8) u3 (a);
  old #(.N(4)) u4 (a[3:0]);
  leaf #(8) u5[1:0] (a);
endmodule";

#[test]
fn one_module_for_each_parameter_set() {
    let lib = library(PARAMETERS);
    let mut options = unexpanded(&["top"]);
    let d = modules_match(&lib, &options).unwrap();
    assert!(!d.expanded);
    assert_eq!(
        outline(&d),
        [
            "top: leaf leaf#2 leaf#2 old old#2 leaf leaf",
            "leaf: ",
            "leaf#2: ",
            "old: leaf",
            "old#2: leaf#2",
        ]
    );
    let u0 = &d[d.find("top.u0").unwrap()];
    let leaf = &d[u0.module.unwrap()];
    assert_eq!(leaf.signal("t").unwrap().ty.width(), 16);
    assert!(std::ptr::eq(&*u0.ports, &*leaf.ports));
    assert!(std::ptr::eq(&*u0.signals, &*leaf.signals));
    assert_eq!(u0.connections.len(), 1);

    options.tops = vec!["top".into(), "leaf".into()];
    let d = elaborate(&lib, &options);
    let tops: Vec<&str> = d.tops.iter().map(|&t| d[t].path.as_str()).collect();
    assert_eq!(tops, ["top", "leaf"]);
    assert_eq!(d[d.tops[1]].signal("t").unwrap().ty.width(), 8);
}

#[test]
fn interface_ports_have_an_interface_of_their_own() {
    let lib = library(
        "interface bus #(parameter W = 1); logic [W-1:0] d; modport r (input d); endinterface
module leaf (bus b, output y); logic [$bits(b.d):0] t; assign t = {b.d, 1'b1}; assign y = ^t; endmodule
module mid (bus.r c, output y); leaf u (c, y); endmodule
module top (output [4:0] y);
  bus #(4) b0 ();
  bus #(4) b1 ();
  bus #(6) b2 ();
  leaf u0 (b0, y[0]);
  leaf u1 (b1, y[1]);
  leaf u2 (b2, y[2]);
  leaf u3 (b0.r, y[3]);
  mid u4 (b2, y[4]);
endmodule",
    );
    let d = modules_match(&lib, &unexpanded(&["top"])).unwrap();
    assert!(d.diagnostics.is_empty(), "{:?}", d.diagnostics);
    let width = |path| d[d.find(path).unwrap()].signal("t").unwrap().ty.width();
    assert_eq!((width("leaf"), width("leaf#2")), (5, 7));
    assert_eq!(d[d.find("leaf.b").unwrap()].definition, "bus");
    assert!(d[d.find("leaf").unwrap()].children.is_empty());
}

#[test]
fn recursion_ends_or_is_an_error() {
    let lib = library(
        "module tree #(parameter D = 3) (input a, output y);
  if (D > 0) begin : g
    wire [1:0] t;
    tree #(D - 1) l (a, t[0]);
    tree #(D - 1) r (a, t[1]);
    assign y = ^t;
  end else assign y = a;
endmodule
module ping (input a); pong p (a); endmodule
module pong (input a); ping p (a); endmodule",
    );
    let d = elaborate(&lib, &unexpanded(&["tree"]));
    assert!(d.diagnostics.is_empty(), "{:?}", d.diagnostics);
    let expected = [
        "tree: tree#2 tree#2",
        "tree#2: tree#3 tree#3",
        "tree#3: tree#4 tree#4",
        "tree#4: ",
    ];
    assert_eq!(outline(&d), expected);

    let d = elaborate(&lib, &unexpanded(&["ping"]));
    assert_eq!(codes(&d), ["E-RECURSIVE-INST"]);
    assert_eq!(outline(&d), ["ping: pong", "pong: ping"]);
}

#[test]
fn endless_parameters_are_an_error() {
    let run = || {
        let lib =
            library("module grow #(parameter N = 0) (input a); grow #(N + 1) u (a); endmodule");
        let d = elaborate(&lib, &unexpanded(&["grow"]));
        assert_eq!(codes(&d), ["E-RECURSIVE-INST"]);
    };
    let thread = std::thread::Builder::new().stack_size(1 << 30);
    thread.spawn(run).unwrap().join().unwrap();
}

/// Paths of the signals that the processes of module `path` name.
#[allow(clippy::unwrap_used)] // only tests call it
fn named_signals(d: &Design, path: &str) -> Vec<String> {
    let module = &d[d.find(path).unwrap()];
    let mut out = Vec::new();
    for p in &module.processes {
        if let Stmt::Assign { lhs, rhs, .. } = &p.body {
            for s in lhs.iter().chain([rhs]).flat_map(|e| e.signals()) {
                out.push(format!(
                    "{}.{}",
                    d[s.instance()].path,
                    d[s.instance()].signals[s.index()].name
                ));
            }
        }
    }
    out
}

#[test]
fn names_above_a_module_split_it_when_they_differ() {
    let lib = library(
        "module leaf (output y); assign y = ^mid.s; endmodule
module twig (output y); leaf u (y); endmodule
module mid #(parameter W = 2) (output y, z); wire [W-1:0] s; twig u (y); twig v (z); endmodule
module top (output a, b, c, d, e, f);
  mid m0 (a, b);
  mid m1 (c, d);
  mid #(5) m2 (e, f);
endmodule",
    );
    let d = modules_match(&lib, &unexpanded(&["top"])).unwrap();
    assert!(d.diagnostics.is_empty(), "{:?}", d.diagnostics);
    assert_eq!(
        outline(&d),
        [
            "top: mid mid mid#2",
            "mid: twig twig",
            "twig: leaf",
            "leaf: ",
            "mid#2: twig#2 twig#2",
            "twig#2: leaf#2",
            "leaf#2: ",
        ]
    );
    assert_eq!(named_signals(&d, "leaf"), ["leaf.y", "mid.s"]);
    assert_eq!(named_signals(&d, "leaf#2"), ["leaf#2.y", "mid#2.s"]);
}

#[test]
fn names_below_a_module_keep_their_path() {
    let lib = library(
        "interface bus; logic d; endinterface
module leaf (output y); wire n; assign y = n; endmodule
module mid (output y);
  wire [1:0] t;
  bus b ();
  for (genvar i = 0; i < 2; i++) begin : g wire w; leaf u[1:0] (t); end
  assign y = ^t;
endmodule
module top (output [4:0] y);
  mid a (y[0]);
  mid b (y[1]);
  assign y[2] = b.g[1].u[0].n;
  assign y[3] = a.g[0].w ^ b.g[1].w;
  assign y[4] = b.b.d;
  wire bad = b.g[1].u[0].none;
endmodule",
    );
    let d = modules_match(&lib, &unexpanded(&["top"])).unwrap();
    assert_eq!(
        named_signals(&d, "top"),
        [
            "top.y",
            "top.b.g[1].u[0].n",
            "top.y",
            "top.a.g[0].w",
            "top.b.g[1].w",
            "top.y",
            "top.b.b.d",
            "top.bad",
        ]
    );
    assert_eq!(codes(&d), ["E-UNDECLARED"]);
    assert!(d
        .preorder()
        .iter()
        .all(|&id| d[id].path != "top.b.g[1].u[0]"));
}

#[test]
fn names_that_lead_nowhere_are_errors() {
    let lib = library(
        "module leaf (output y); assign y = nowhere.s; endmodule
module top (output y); leaf u (y); wire v = u.none; endmodule",
    );
    let d = elaborate(&lib, &unexpanded(&["top"]));
    let messages: Vec<&str> = d.diagnostics.iter().map(|d| d.message.as_str()).collect();
    assert_eq!(
        messages,
        [
            "'none' is not declared in 'top.u'",
            "undeclared identifier 'nowhere'"
        ]
    );
}

#[test]
fn drivers_of_instances_are_those_of_the_dataflow() {
    let problems = for_each_active(Stage::Dataflow, |fx| {
        let d = elaborate_fixture(fx).design;
        let in_process =
            |d: &&Driver| matches!(d.origin, Origin::Process { .. } | Origin::MemoryWrite);
        let sorted = |drivers: Vec<Driver>| {
            let mut text: Vec<String> = drivers.iter().map(|d| format!("{d:?}")).collect();
            text.sort();
            text
        };
        let flow = analyze(&d).drivers;
        let all = flow.iter().filter(in_process).cloned().collect();
        let each = d.instances().flat_map(|(id, _)| process_drivers(&d, id));
        if d.expanded && sorted(all) != sorted(each.collect()) {
            return Err(fx.path.display().to_string());
        }
        Ok(())
    });
    assert!(problems.is_empty(), "{problems:?}");
}

#[test]
fn dataflow_is_refused() {
    let d = elaborate(&library(PARAMETERS), &unexpanded(&["top"]));
    let flow = analyze(&d);
    assert!(flow.drivers.is_empty());
    assert_eq!(flow.diagnostics.len(), 1);
    assert_eq!(flow.diagnostics[0].code.as_str(), "E-NOT-EXPANDED");
}
