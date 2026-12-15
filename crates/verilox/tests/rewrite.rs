// SPDX-License-Identifier: Apache-2.0
//! Source rewriting: each test compiles real files and checks the edited
//! text, so formatting and comments that must survive are part of the
//! expected output.

use std::path::PathBuf;

use verilox::elab::Direction;
use verilox::rewrite::{RewriteError, Rewriter};
use verilox::{Compiled, Sources};

struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn compile(test: &str, files: &[(&str, &str)]) -> std::io::Result<(Dir, Compiled)> {
    let dir = std::env::temp_dir().join(format!("verilox-rewrite-{}-{test}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let mut sources = Sources::default();
    for (name, text) in files {
        let path = dir.join(name);
        std::fs::write(&path, text)?;
        if !name.ends_with(".svh") {
            sources.files.push(path);
        }
    }
    sources.include_dirs.push(dir.clone());
    let compiled = verilox::compile(&sources).map_err(std::io::Error::other)?;
    Ok((Dir(dir), compiled))
}

/// Edited files as (file name, text).
fn finish(r: Rewriter, c: &Compiled) -> Result<Vec<(String, String)>, RewriteError> {
    Ok(r.finish(c)?
        .into_iter()
        .map(|(p, t)| {
            let name = p.file_name().unwrap_or_default();
            (name.to_string_lossy().into_owned(), t)
        })
        .collect())
}

fn only(r: Rewriter, c: &Compiled) -> Result<String, RewriteError> {
    let mut out = finish(r, c)?;
    assert_eq!(out.len(), 1, "{out:?}");
    Ok(out.remove(0).1)
}

#[test]
fn rename_follows_scopes_and_keeps_formatting() {
    let src = "\
module m (input  logic [3:0] d,   // data in
          output logic [3:0] q);
  typedef struct packed { logic [3:0] d; } s_t;
  s_t s;
  function automatic logic [3:0] f(input logic [3:0] d);
    return d;
  endfunction
  for (genvar i = 0; i < 2; i++) begin : g
    logic [3:0] d;
    assign d = q;
  end
  assign s = '{d: d};
  assign q = f(d) ^ s.d;
endmodule
";
    let (_d, c) = compile("scopes", &[("m.sv", src)]).unwrap();
    let mut r = Rewriter::new();
    r.rename(&c, "m", "d", "data").unwrap();
    assert_eq!(
        only(r, &c).unwrap(),
        "\
module m (input  logic [3:0] data,   // data in
          output logic [3:0] q);
  typedef struct packed { logic [3:0] d; } s_t;
  s_t s;
  function automatic logic [3:0] f(input logic [3:0] d);
    return d;
  endfunction
  for (genvar i = 0; i < 2; i++) begin : g
    logic [3:0] d;
    assign d = q;
  end
  assign s = '{d: data};
  assign q = f(data) ^ s.d;
endmodule
"
    );
}

#[test]
fn rename_port_updates_connections_in_instances() {
    let child = "module child (input logic a, output logic y);\n  assign y = a;\nendmodule\n";
    let top = "\
module top (input logic a, b, output logic [2:0] y);
  child u0 (.a(b), .y(y[0]));
  child u1 (.a, .y(y[1]));
  child u2 (a, y[2]);
endmodule
";
    let (_d, c) = compile("port", &[("child.sv", child), ("top.sv", top)]).unwrap();
    let mut r = Rewriter::new();
    r.rename(&c, "child", "a", "din").unwrap();
    assert_eq!(
        finish(r, &c).unwrap(),
        [
            (
                "child.sv".to_string(),
                "module child (input logic din, output logic y);\n  assign y = din;\nendmodule\n"
                    .to_string()
            ),
            (
                "top.sv".to_string(),
                "\
module top (input logic a, b, output logic [2:0] y);
  child u0 (.din(b), .y(y[0]));
  child u1 (.din(a), .y(y[1]));
  child u2 (a, y[2]);
endmodule
"
                .to_string()
            ),
        ]
    );
}

#[test]
fn rename_parameter_updates_overrides_and_defparams() {
    let src = "\
module child #(parameter int W = 4) (output logic [W-1:0] y);
  assign y = '0;
endmodule
module top (output logic [7:0] y);
  child #(.W(8)) u0 (.y(y));
  child u1 ();
  defparam u1.W = 2;
endmodule
";
    let (_d, c) = compile("param", &[("m.sv", src)]).unwrap();
    let mut r = Rewriter::new();
    r.rename(&c, "child", "W", "WIDTH").unwrap();
    assert_eq!(
        only(r, &c).unwrap(),
        "\
module child #(parameter int WIDTH = 4) (output logic [WIDTH-1:0] y);
  assign y = '0;
endmodule
module top (output logic [7:0] y);
  child #(.WIDTH(8)) u0 (.y(y));
  child u1 ();
  defparam u1.WIDTH = 2;
endmodule
"
    );
}

#[test]
fn rename_signal_through_implicit_connection_and_labels() {
    let src = "\
module child (input logic a);
endmodule
module top (input logic a);
  child u (.a);
  for (genvar i = 0; i < 1; i++) begin : a_blk
  end : a_blk
endmodule
";
    let (_d, c) = compile("implicit", &[("m.sv", src)]).unwrap();
    let mut r = Rewriter::new();
    r.rename(&c, "top", "a", "x").unwrap();
    r.rename(&c, "top", "a_blk", "blk").unwrap();
    assert_eq!(
        only(r, &c).unwrap(),
        "\
module child (input logic a);
endmodule
module top (input logic x);
  child u (.a(x));
  for (genvar i = 0; i < 1; i++) begin : blk
  end : blk
endmodule
"
    );
}

#[test]
fn rename_refuses_names_that_would_change_meaning() {
    let src = "\
package p;
  localparam int K = 1;
endpackage
module child (input logic a);
endmodule
module m (input logic a, b);
  import p::*;
  logic [K:0] t;
  child u (.*);
  function automatic logic f(input logic c);
    return c ^ a;
  endfunction
endmodule
";
    let (_d, c) = compile("refuse", &[("m.sv", src)]).unwrap();
    let err = |module: &str, old: &str, new: &str| {
        Rewriter::new().rename(&c, module, old, new).unwrap_err()
    };
    let named = |name: &str| (String::from("m"), name.to_string());
    assert!(matches!(
        err("m", "zz", "y"),
        RewriteError::UnknownName { .. }
    ));
    assert!(
        matches!(err("m", "a", "b"), RewriteError::AlreadyDeclared { module, name } if (module.clone(), name.clone()) == named("b"))
    );
    assert!(
        matches!(err("m", "a", "c"), RewriteError::AlreadyDeclared { name, .. } if name == "c")
    );
    assert!(matches!(err("m", "t", "K"), RewriteError::NameInUse { name, .. } if name == "K"));
    assert!(matches!(
        err("m", "a", "logic"),
        RewriteError::InvalidName(_)
    ));
    assert!(matches!(
        err("nope", "a", "b"),
        RewriteError::UnknownModule(_)
    ));
    assert!(matches!(
        err("child", "a", "x"),
        RewriteError::WildcardConnection { module, instance } if module == "m" && instance == "u"
    ));
}

#[test]
fn rename_edits_macro_arguments_and_refuses_macro_text() {
    let src = "\
`define BUF(x) assign x = in;
`define USE assign out = in;
module m (input logic in, output logic out, w);
  `BUF(w)
  `USE
endmodule
";
    let (_d, c) = compile("macro", &[("m.sv", src)]).unwrap();
    let mut r = Rewriter::new();
    r.rename(&c, "m", "w", "wire_w").unwrap();
    assert_eq!(
        only(r, &c).unwrap(),
        src.replace("w);", "wire_w);")
            .replace("`BUF(w)", "`BUF(wire_w)")
    );
    assert_eq!(
        Rewriter::new().rename(&c, "m", "out", "o").unwrap_err(),
        RewriteError::InMacro("USE".into())
    );
}

#[test]
fn rename_in_an_included_file() {
    let inc = "logic shared;\n";
    let src =
        "module m (output logic y);\n  `include \"decl.svh\"\n  assign y = shared;\nendmodule\n";
    let (_d, c) = compile("include", &[("decl.svh", inc), ("m.sv", src)]).unwrap();
    let mut r = Rewriter::new();
    r.rename(&c, "m", "shared", "s").unwrap();
    assert_eq!(
        finish(r, &c).unwrap(),
        [
            (
                "m.sv".to_string(),
                "module m (output logic y);\n  `include \"decl.svh\"\n  assign y = s;\nendmodule\n"
                    .to_string()
            ),
            ("decl.svh".to_string(), "logic s;\n".to_string()),
        ]
    );
}

#[test]
fn add_port_follows_the_header_style() {
    let src = "\
module lines (
  input  logic clk, // clock
  output logic q
);
endmodule
module inline (input logic a, output logic y);
endmodule
module bare;
endmodule
module old (a, y);
  input a;
  output y;
  assign y = a;
endmodule
";
    let (_d, c) = compile("add", &[("m.sv", src)]).unwrap();
    let mut r = Rewriter::new();
    r.add_port(&c, "lines", Direction::In, "logic [7:0]", "d")
        .unwrap();
    r.add_port(&c, "lines", Direction::Out, "logic", "v")
        .unwrap();
    r.add_port(&c, "inline", Direction::In, "", "b").unwrap();
    r.add_port(&c, "bare", Direction::In, "logic", "a").unwrap();
    r.add_port(&c, "bare", Direction::Out, "logic", "y")
        .unwrap();
    r.add_port(&c, "old", Direction::In, "[3:0]", "b").unwrap();
    assert_eq!(
        only(r, &c).unwrap(),
        "\
module lines (
  input  logic clk, // clock
  output logic q,
  input logic [7:0] d,
  output logic v
);
endmodule
module inline (input logic a, output logic y, input b);
endmodule
module bare (input logic a, output logic y);
endmodule
module old (a, y, b);
  input a;
  output y;
  input [3:0] b;
  assign y = a;
endmodule
"
    );
}

#[test]
fn add_port_checks_its_inputs() {
    let (_d, c) = compile(
        "addcheck",
        &[("m.sv", "module m (input logic a);\nendmodule\n")],
    )
    .unwrap();
    let mut r = Rewriter::new();
    let e = r
        .add_port(&c, "m", Direction::In, "logic", "a")
        .unwrap_err();
    assert!(matches!(e, RewriteError::AlreadyDeclared { .. }));
    let e = r
        .add_port(&c, "m", Direction::In, "logic [", "b")
        .unwrap_err();
    assert!(matches!(e, RewriteError::InvalidText(_)));
    r.add_port(&c, "m", Direction::In, "logic", "b").unwrap();
    let e = r
        .add_port(&c, "m", Direction::Out, "logic", "b")
        .unwrap_err();
    assert!(matches!(e, RewriteError::AlreadyDeclared { .. }));
    let e = r
        .add_port(&c, "m", Direction::Interface, "", "c")
        .unwrap_err();
    assert!(matches!(e, RewriteError::Unsupported(_)));
}

#[test]
fn remove_port_from_headers_and_instances() {
    let src = "\
module ansi (
  input  logic a, b,
  input  logic c, // kept
  output logic y  // removed
);
  assign y = a;
endmodule
module old (a, b, y);
  input a, b;
  output y;
  wire y;
endmodule
module top (input logic p, output logic q);
  ansi u0 (.a(p), .b(p), .c(p), .y(q));
  old u1 (
    .a(p), // removed
    .b(p), // kept
    .y()
  );
endmodule
";
    let (_d, c) = compile("remove", &[("m.sv", src)]).unwrap();
    let mut r = Rewriter::new();
    r.remove_port(&c, "ansi", "a").unwrap();
    r.remove_port(&c, "ansi", "y").unwrap();
    r.remove_port(&c, "old", "y").unwrap();
    r.remove_port(&c, "old", "a").unwrap();
    assert_eq!(
        only(r, &c).unwrap(),
        "\
module ansi (
  input  logic b,
  input  logic c // kept
);
  assign y = a;
endmodule
module old (b);
  input b;
endmodule
module top (input logic p, output logic q);
  ansi u0 (.b(p), .c(p));
  old u1 (
    .b(p) // kept
  );
endmodule
"
    );
}

#[test]
fn remove_port_refuses_positional_instances() {
    let src = "\
module child (input logic a, b);
endmodule
module top (input logic p);
  child u (p, p);
endmodule
";
    let (_d, c) = compile("positional", &[("m.sv", src)]).unwrap();
    let mut r = Rewriter::new();
    assert_eq!(
        r.remove_port(&c, "child", "a").unwrap_err(),
        RewriteError::PositionalConnection {
            module: "top".into(),
            instance: "u".into()
        }
    );
    assert!(matches!(
        r.remove_port(&c, "child", "zz").unwrap_err(),
        RewriteError::NotAPort { .. }
    ));
    assert!(finish(r, &c).unwrap().is_empty());
}

#[test]
fn insert_indents_like_the_last_item() {
    let src = "\
module m (input logic a, output logic y);
    assign y = a;
endmodule
module e; endmodule
";
    let (_d, c) = compile("insert", &[("m.sv", src)]).unwrap();
    let mut r = Rewriter::new();
    r.insert(&c, "m", "logic t;\nalways_comb begin\n  t = a;\nend")
        .unwrap();
    r.insert(&c, "e", "wire w;").unwrap();
    assert!(matches!(
        r.insert(&c, "m", "assign = ;"),
        Err(RewriteError::InvalidText(_))
    ));
    assert_eq!(
        only(r, &c).unwrap(),
        "\
module m (input logic a, output logic y);
    assign y = a;
    logic t;
    always_comb begin
      t = a;
    end
endmodule
module e;
  wire w;
endmodule
"
    );
}

#[test]
fn overlapping_edits_are_refused() {
    let (_d, c) = compile(
        "overlap",
        &[("m.sv", "module m (input logic a, b);\nendmodule\n")],
    )
    .unwrap();
    let mut r = Rewriter::new();
    r.rename(&c, "m", "a", "x").unwrap();
    r.remove_port(&c, "m", "a").unwrap();
    assert!(matches!(r.finish(&c), Err(RewriteError::Overlap(_))));
}

#[test]
fn rename_follows_hierarchical_references() {
    let src = "\
module leaf (input logic clk);
  logic busy;
  initial $display(\"%0d\", top.busy);
endmodule
module top (input logic clk);
  typedef struct packed { logic busy; } s_t;
  s_t s;
  logic busy;
  leaf u (.clk);
  for (genvar i = 0; i < 2; i++) begin : g
    leaf v (.clk);
  end
  assign s.busy = u.busy | g[1].v.busy;
  check: assert property (@(posedge clk) u.busy |-> s.busy);
endmodule
";
    let (_d, c) = compile("hier", &[("m.sv", src)]).unwrap();
    let mut r = Rewriter::new();
    r.rename(&c, "leaf", "busy", "active").unwrap();
    r.rename(&c, "top", "busy", "running").unwrap();
    assert_eq!(
        only(r, &c).unwrap(),
        "\
module leaf (input logic clk);
  logic active;
  initial $display(\"%0d\", top.running);
endmodule
module top (input logic clk);
  typedef struct packed { logic busy; } s_t;
  s_t s;
  logic running;
  leaf u (.clk);
  for (genvar i = 0; i < 2; i++) begin : g
    leaf v (.clk);
  end
  assign s.busy = u.active | g[1].v.active;
  check: assert property (@(posedge clk) u.active |-> s.busy);
endmodule
"
    );
}

/// Every edit that adds or removes lines, on an ANSI and a non-ANSI module.
fn edit_lines(test: &str, src: &str) -> Result<String, Box<dyn std::error::Error>> {
    let (_dir, c) = compile(test, &[("t.sv", src)])?;
    let mut r = Rewriter::new();
    for m in ["ansi", "classic", "bare"] {
        r.add_port(&c, m, Direction::In, "logic [1:0]", "extra")?;
        r.insert(&c, m, "logic t;\n\nassign t = 1'b0;")?;
    }
    r.remove_port(&c, "ansi", "b")?;
    r.remove_port(&c, "classic", "b")?;
    r.rename(&c, "ansi", "a", "din")?;
    Ok(only(r, &c)?)
}

#[test]
fn edits_use_the_line_ending_of_the_file() {
    let src = "\
module ansi (
  input  logic a, // data
  input  logic b,
  output logic y
);
  assign y = a;
endmodule
module classic (a, b, y);
  input a; // data
  input b;
  output y;
  assign y = a;
endmodule
module bare; endmodule
";
    let lf = edit_lines("lf", src).unwrap();
    assert!(!lf.contains('\r'));
    let crlf = edit_lines("crlf", &src.replace('\n', "\r\n")).unwrap();
    assert_eq!(crlf, lf.replace('\n', "\r\n"));
}
