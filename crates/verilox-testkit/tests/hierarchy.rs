// SPDX-License-Identifier: Apache-2.0
//! Random designs of several modules, simulated by Icarus Verilog: the source
//! against the elaborated Verilog, the RTLIL and edited netlists, and their
//! gates against the same gates flattened. `TESTING.md` says how to run other
//! seeds.

#![allow(clippy::unwrap_used, clippy::panic)] // every function here is test code

use std::ffi::OsString;
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use verilox::netlist::{ModuleId, Netlist};
use verilox_testkit::evaluate::{number, Built, Random};

type Named = (String, u32);

#[derive(Clone, Default)]
struct Module {
    name: String,
    inputs: Vec<Named>,
    outputs: Vec<Named>,
    /// Whether the module has the parameter `P`, of 4 bits.
    parameter: bool,
    /// A net that the module drives when its input `oe` is 1.
    pad: Option<u32>,
    /// What others can read by a path.
    inside: Vec<Named>,
    /// Variables that change during a clock edge, which only a value that no
    /// register takes may read.
    changing: Vec<Named>,
    /// Registers that an `initial` procedure above may start: their
    /// declarations have a value, which comes first (LRM 6.21).
    starts: Vec<Named>,
    /// Inputs that an instance may leave out: with a default, or pulled by their
    /// type.
    optional: Vec<(String, u32, Optional)>,
    /// Whether any input may be left out, as `` `unconnected_drive`` gives it
    /// this value.
    drive: Option<bool>,
    /// The widths of the members of a structure that is an input `pi` and an
    /// output `po`.
    pair: Option<(u32, u32)>,
    /// The width of the elements of two arrays, an input `vi` and an output
    /// `vo`.
    list: Option<u32>,
    /// Packages and primitives.
    outside: Vec<String>,
    header: String,
    items: Vec<String>,
}

#[derive(Clone, Copy, PartialEq)]
enum Optional {
    Default(u32),
    Pull(bool),
}

impl Module {
    fn text(&self) -> String {
        let text = format!(
            "{}\n  {}\nendmodule\n",
            self.header,
            self.items.join("\n  ")
        );
        match self.drive {
            Some(high) => format!(
                "`unconnected_drive pull{}\n{text}`nounconnected_drive\n",
                u32::from(high)
            ),
            None => text,
        }
    }

    /// Whether only a header with the types of its ports can declare them.
    fn needs_types(&self) -> bool {
        !self.optional.is_empty() || self.pair.is_some() || self.list.is_some()
    }
}

#[derive(Clone)]
struct Case {
    modules: Vec<Module>,
}

impl Case {
    /// The modules that the top module uses.
    fn text(&self) -> String {
        let mut texts: Vec<String> = Vec::new();
        let mut outside = String::new();
        for m in self.modules.iter().rev() {
            let used = format!("{} ", m.name);
            if texts.is_empty() || texts.iter().any(|t| t.contains(&used)) {
                texts.push(m.text());
                outside += &m.outside.concat();
            }
        }
        format!(
            "`default_nettype none\n{outside}{}`default_nettype wire\n",
            texts.concat()
        )
    }

    /// The primitives, which RTLIL and the gates use as cells.
    fn primitives(&self) -> String {
        let outside = self.modules.iter().flat_map(|m| &m.outside);
        let primitives = outside.filter(|t| t.starts_with("primitive "));
        primitives.cloned().collect()
    }

    fn top(&self) -> &Module {
        self.modules.last().unwrap()
    }
}

struct Writer<'r> {
    r: &'r mut Random,
    /// Names of the module that are ready to be read, with their widths.
    pool: Vec<Named>,
    module: Module,
    count: u32,
    /// How the names of the modules start.
    start: &'r str,
    /// Whether to read no paths: `always_comb` of Icarus does not wait for them.
    plain: bool,
}

fn range(width: u32) -> String {
    match width {
        1 => String::new(),
        _ => format!("[{}:0] ", width - 1),
    }
}

impl Writer<'_> {
    fn width(&mut self) -> u32 {
        [1, 2, 3, 4, 5, 8][self.r.below(6) as usize]
    }

    fn fresh(&mut self, start: &str) -> String {
        self.count += 1;
        format!("{start}{}", self.count)
    }

    fn constant(&mut self, width: u32) -> String {
        format!("{width}'d{}", self.r.below(1 << width))
    }

    fn leaf(&mut self) -> String {
        if self.r.below(8) == 0 {
            let width = self.width();
            return self.constant(width);
        }
        // What came last is read more often.
        let n = self.pool.len() as u32;
        let at = self.r.below(n).max(self.r.below(n));
        let (name, width) = self.pool[at as usize].clone();
        if self.plain && name.contains('.') {
            return self.constant(width.min(8));
        }
        if width == 1 || self.r.below(3) > 0 {
            return name;
        }
        let low = self.r.below(width);
        match self.r.below(2) {
            0 => format!("{name}[{low}]"),
            _ => format!("{name}[{}:{low}]", low + self.r.below(width - low)),
        }
    }

    fn expression(&mut self, depth: u32) -> String {
        if depth == 0 || self.r.below(5) == 0 {
            return self.leaf();
        }
        let a = self.expression(depth - 1);
        let b = self.expression(depth - 1);
        match self.r.below(9) {
            0 => format!("(~{a})"),
            1 => {
                let c = self.leaf();
                format!("(^{c} ? {a} : {b})")
            }
            2 => format!("{{{a}, {b}}}"),
            3 => {
                let op = self.r.pick(&["==", "<", "!=", ">="]);
                format!("({a} {op} {b})")
            }
            _ => {
                let op = self.r.pick(&["+", "-", "&", "|", "^"]);
                format!("({a} {op} {b})")
            }
        }
    }

    fn item(&mut self, text: String) {
        self.module.items.push(text);
    }

    fn ready(&mut self, name: &str, width: u32) {
        self.pool.push((name.to_string(), width));
        self.module.inside.push((name.to_string(), width));
    }

    /// The start of a clocked statement, with an enable or without.
    fn enable(&mut self) -> String {
        match self.r.below(3) {
            0 => format!("if (^{}) ", self.leaf()),
            _ => String::new(),
        }
    }

    fn net(&mut self) {
        let (n, w) = (self.fresh("n"), self.width());
        let kind = self.r.below(3);
        self.plain = kind == 1;
        let e = self.expression(2);
        self.plain = false;
        let text = match kind {
            0 => format!("wire {}{n} = {e};", range(w)),
            1 => format!("logic {}{n}; always_comb {n} = {e};", range(w)),
            _ => format!("logic {}{n}; assign {n} = {e};", range(w)),
        };
        self.item(text);
        self.ready(&n, w);
        if self.r.below(3) == 0 {
            let (g, far) = (self.fresh("t"), self.fresh("n"));
            let near = format!("{n}_net");
            self.item(format!(
                "wire {0}{near} = {n}; wire {0}{far}; tran {g} [{1}:0] ({far}, {near});",
                range(w),
                w - 1
            ));
            self.ready(&far, w);
        }
    }

    /// A net whose type joins its drivers.
    fn wired(&mut self) {
        let (n, w) = (self.fresh("w"), self.width());
        let kind = self.r.pick(&["wand", "wor", "triand", "trior"]);
        let mut text = format!("{kind} {}{n}_net;", range(w));
        for _ in 0..2 + self.r.below(2) {
            let e = self.expression(1);
            let _ = write!(text, " assign {n}_net = {w}'({e}) ^ {w}'d0;");
        }
        // Icarus makes one net of a wired net and one that is assigned to it or
        // from it.
        let _ = match self.r.below(2) {
            0 => write!(text, " wire {}{n} = {n}_net ^ {w}'d0;", range(w)),
            _ => write!(text, " logic {}{n}; always_comb {n} = {n}_net;", range(w)),
        };
        self.item(text);
        self.ready(&n, w);
    }

    /// A net that has a value while nothing drives it.
    fn pulled(&mut self) {
        let (n, w) = (self.fresh("t"), self.width());
        let kind = self.r.pick(&["tri0", "tri1"]);
        // Yosys makes one net of a net that is always driven and its value.
        let on = format!("{{{}, {}top.s}}", self.leaf(), self.start);
        let e = self.expression(1);
        // A value that can be z itself is not followed.
        let value = format!("^{on} ? {w}'({e}) ^ {w}'d0 : {{{w}{{1'bz}}}}");
        let text = match self.r.below(2) {
            0 => format!("{kind} {}{n} = {value};", range(w)),
            _ => format!("{kind} {}{n}; assign {n} = {value};", range(w)),
        };
        self.item(text);
        self.ready(&n, w);
    }

    /// An instance of a primitive: a table of three inputs, or a flip-flop.
    fn primitive(&mut self) {
        let (n, u) = (self.fresh("c"), self.fresh("u"));
        let name = format!("{}_{n}", self.module.name);
        let (a, b) = (self.leaf(), self.leaf());
        if self.r.below(3) == 0 {
            self.module.outside.push(format!(
                "primitive {name} (q, c, d);
  output reg q;
  input c, d;
  initial q = 1'b0;
  table
    (01) 0 : ? : 0;
    (01) 1 : ? : 1;
    (?0) ? : ? : -;
    ? * : ? : -;
  endtable
endprimitive
"
            ));
            self.item(format!("wire {n}; {name} {u} ({n}, clk, ^{a});"));
            self.module.changing.push((n, 1));
            return;
        }
        let c = self.leaf();
        let mut rows = String::new();
        for k in 0..8 {
            let v = self.r.below(2);
            let _ = writeln!(rows, "    {} {} {} : {v};", k >> 2, k >> 1 & 1, k & 1);
        }
        self.module.outside.push(format!(
            "primitive {name} (o, a, b, c);
  output o;
  input a, b, c;
  table
{rows}  endtable
endprimitive
"
        ));
        self.item(format!("wire {n}; {name} {u} ({n}, ^{a}, ^{b}, ^{c});"));
        self.ready(&n, 1);
    }

    /// A task with outputs or a function, and a procedure that calls it.
    fn task(&mut self) {
        let (t, y, z) = (self.fresh("t"), self.fresh("y"), self.fresh("z"));
        let (a, b, c) = (self.width(), self.width(), self.width());
        self.plain = true;
        let (e, x) = (self.expression(1), self.expression(1));
        self.plain = false;
        let (ra, rb, rc) = (range(a), range(b), range(c));
        let work = format!("y = {b}'(x + z); z = z ^ {c}'(x);");
        let (declared, call) = match self.r.below(3) {
            0 => (
                format!("task automatic {t}(input logic {ra}x, output logic {rb}y, inout logic {rc}z); {work} endtask"),
                format!("{t}({a}'({x}), {y}, {z});"),
            ),
            1 => (
                format!("task {t}; input {ra}x; output {rb}y; inout {rc}z; begin {work} end endtask"),
                format!("{t}({a}'({x}), {y}, {z});"),
            ),
            _ => (
                format!("function automatic logic {rb}{t}(input logic {ra}x, input logic {rc}z); logic {rb}y; {work} return y; endfunction"),
                format!("{y} = {t}({a}'({x}), {z});"),
            ),
        };
        self.item(format!(
            "{declared} logic {rb}{y}; logic {rc}{z}; always_comb begin {z} = {c}'({e}); {call} end"
        ));
        self.ready(&y, b);
        self.ready(&z, c);
    }

    fn register(&mut self) {
        let (n, w) = (self.fresh("r"), self.width());
        let (first, reset) = (self.constant(w), self.constant(w));
        self.pool.push((n.clone(), w));
        let (e, on, enable) = (self.expression(2), self.leaf(), self.enable());
        self.pool.pop();
        let start = match self.r.below(2) {
            0 => {
                self.module.starts.push((n.clone(), w));
                format!("logic {}{n} = {first};", range(w))
            }
            _ => format!("logic {}{n}; initial {n} = {first};", range(w)),
        };
        let body = match self.r.below(3) {
            0 => format!("if (&{on}) {n} <= {reset}; else {enable}{n} <= {e};"),
            _ => format!("{enable}{n} <= {e};"),
        };
        let (edge, body) = match self.r.below(5) {
            0 => {
                let reset = format!("{}top.s", self.start);
                (
                    format!(" or negedge {reset}"),
                    format!("if (!{reset}) {n} <= {first}; else {body}"),
                )
            }
            _ => (String::new(), body),
        };
        self.item(format!("{start} always_ff @(posedge clk{edge}) {body}"));
        self.ready(&n, w);
    }

    /// A procedure with a named block whose variable is read by its path.
    fn block(&mut self, scope: &str) -> (String, Vec<Named>) {
        let kind = self.r.below(4);
        let (b, n) = (self.fresh("b"), self.fresh("t"));
        let (v, w) = (self.width(), self.width());
        let first = self.constant(v);
        self.plain = kind < 2;
        let (e, x, enable) = (self.expression(1), self.leaf(), self.enable());
        self.plain = false;
        let var = format!("logic {}v", range(v));
        let text = match kind {
            0 => format!(
                "logic {}{n}; always_comb begin : {b} {var}; v = {e}; {n} = v ^ {x}; end",
                range(w)
            ),
            1 => format!(
                "logic {}{n}; always_comb begin : {b} {n} = {x}; begin : in {var}; v = {e}; {n} = {n} + v; end end",
                range(w)
            ),
            2 => format!(
                "logic {}{n} = 0; always_ff @(posedge clk) begin : {b} {var}; {enable}v = v + {e}; {n} <= v; end initial {b}.v = {first};",
                range(w)
            ),
            _ => format!(
                "logic {}{n}; initial begin : {b} {var}; v = {first}; end assign {n} = {x};",
                range(w)
            ),
        };
        let inner = if text.contains("begin : in ") {
            "in."
        } else {
            ""
        };
        let variable = format!("{scope}{b}.{inner}v");
        let mut names = vec![(format!("{scope}{n}"), w)];
        match kind {
            2 => self.module.changing.push((variable, v)),
            _ => names.push((variable, v)),
        }
        (text, names)
    }

    fn named_block(&mut self) {
        let (text, names) = self.block("");
        self.item(text);
        for (n, w) in names {
            self.ready(&n, w);
        }
    }

    fn memory(&mut self) {
        let (m, n, w) = (self.fresh("m"), self.fresh("q"), self.width());
        let address = |me: &mut Self| {
            let e = me.leaf();
            format!("(2'(({e})))")
        };
        let (at, from) = (address(self), address(self));
        let (e, enable) = (self.expression(1), self.enable());
        self.item(format!(
            "logic {0}{m} [0:3]; logic {0}{n}; initial for (int i = 0; i < 4; i++) {m}[i] = i; always_ff @(posedge clk) {enable}{m}[{at}] <= {e}; assign {n} = {m}[{from}];",
            range(w)
        ));
        self.ready(&n, w);
    }

    /// The connections of an instance of `m`, and the nets on its outputs.
    fn connections(&mut self, m: &Module, copies: u32) -> (String, String, Vec<Named>) {
        let (mut nets, mut list, mut names) = (String::new(), vec![".clk(clk)".into()], Vec::new());
        for (p, w) in &m.inputs {
            let e = self.expression(1);
            match m.drive.is_some() && self.r.below(3) == 0 {
                true if self.r.below(2) == 0 => {}
                true => list.push(format!(".{p}()")),
                false => list.push(format!(".{p}({}'({e}))", w * copies)),
            }
        }
        for (p, w, kind) in &m.optional {
            let e = self.expression(1);
            match (self.r.below(3), kind) {
                (0, _) => {}
                (1, Optional::Pull(_)) => list.push(format!(".{p}()")),
                _ => list.push(format!(".{p}({}'({e}))", w * copies)),
            }
        }
        if let Some((hi, lo)) = m.pair {
            let (i, o) = (self.fresh("p"), self.fresh("p"));
            let (a, b) = (self.expression(1), self.expression(1));
            let (a, b) = (format!("{hi}'({a})"), format!("{lo}'({b})"));
            let ty = format!("{}_types::pair_t", m.name);
            // Icarus reads no `'{...}` in a continuous assignment.
            let value = match self.r.below(2) {
                0 => format!("assign {i} = {{{a}, {b}}};"),
                _ => format!("assign {i}.hi = {a}; assign {i}.lo = {b};"),
            };
            let _ = write!(nets, "{ty} {i}; {value} {ty} {o}; ");
            list.push(format!(".pi({i}), .po({o})"));
            names.push((format!("{o}.hi"), hi));
            names.push((format!("{o}.lo"), lo));
        }
        if let Some(w) = m.list {
            let (i, o) = (self.fresh("v"), self.fresh("v"));
            let (a, b) = (self.expression(1), self.expression(1));
            let _ = write!(
                nets,
                "logic {0}{i} [0:1]; assign {i}[0] = {w}'({a}); assign {i}[1] = {w}'({b}); logic {0}{o} [0:1]; ",
                range(w)
            );
            list.push(format!(".vi({i}), .vo({o})"));
            names.push((format!("{o}[0]"), w));
            names.push((format!("{o}[1]"), w));
        }
        for (p, w) in &m.outputs {
            let (n, w) = (self.fresh("o"), w * copies);
            let _ = write!(nets, "wire {}{n}; ", range(w));
            list.push(format!(".{p}({n})"));
            names.push((n, w));
        }
        if let Some(w) = m.pad {
            // Yosys gives a net that is always driven to the port as a constant.
            let oe = format!("{{{}, {}top.s}}", self.leaf(), self.start);
            let n = self.fresh("p");
            let e = self.expression(1);
            let _ = write!(
                nets,
                "wire {}{n}; assign {n} = ^{oe} ? {{{w}{{1'bz}}}} : {w}'({e}); ",
                range(w)
            );
            list.push(format!(".oe(^{oe}), .pad({n})"));
            names.push((n, w));
        }
        (nets, list.join(", "), names)
    }

    fn set_parameter(&mut self, m: &Module) -> String {
        match m.parameter && self.r.below(3) > 0 {
            true => format!("#(.P({})) ", self.constant(4)),
            false => String::new(),
        }
    }

    /// Gives a register in the instance at `path` a first value from here, or
    /// leaves that to the modules above.
    fn start_below(&mut self, m: &Module, path: &str) {
        for (n, w) in &m.starts {
            let register = (format!("{path}.{n}"), *w);
            match self.r.below(3) {
                0 => {
                    let (a, b) = (self.constant(*w), self.constant(*w));
                    let text = match self.r.below(2) {
                        0 => format!("initial {} = {a};", register.0),
                        _ => format!("initial {} = {a} + {b};", register.0),
                    };
                    self.item(text);
                }
                1 => self.module.starts.push(register),
                _ => {}
            }
        }
    }

    fn changing(&mut self, m: &Module, path: &str) {
        let below = m.changing.iter().map(|(n, w)| (format!("{path}.{n}"), *w));
        self.module.changing.extend(below);
    }

    fn instance(&mut self, m: &Module) {
        let u = self.fresh("u");
        // Icarus has no defaults of ports for arrays of instances.
        let is_default = |o: &(String, u32, Optional)| matches!(o.2, Optional::Default(_));
        let can_repeat = m.pad.is_none()
            && m.pair.is_none()
            && m.list.is_none()
            && !m.optional.iter().any(is_default);
        let copies = match self.r.below(4) {
            0 if can_repeat => 2,
            _ => 1,
        };
        let (nets, list, names) = self.connections(m, copies);
        let set = self.set_parameter(m);
        let (array, at) = match copies {
            1 => ("", ""),
            _ => (" [1:0]", "[1]"),
        };
        let name = &m.name;
        let (text, path) = match self.r.below(4) {
            0 => {
                let g = self.fresh("g");
                let text = format!("if (1) begin : {g} {name} {set}{u}{array} ({list}); end");
                (text, format!("{g}.{u}{at}"))
            }
            _ => (
                format!("{name} {set}{u}{array} ({list});"),
                format!("{u}{at}"),
            ),
        };
        self.item(format!("{nets}{text}"));
        for (n, w) in names {
            self.ready(&n, w);
        }
        for (n, w) in &m.inside {
            if self.r.below(3) == 0 {
                self.ready(&format!("{path}.{n}"), *w);
            }
        }
        self.changing(m, &path);
        self.start_below(m, &path);
    }

    fn generate(&mut self, below: &[Module]) {
        let g = self.fresh("g");
        let count = 2 + self.r.below(2);
        let at = self.r.below(count);
        let scope = format!("{g}[{at}].");
        let child = below.iter().rfind(|m| m.pad.is_none());
        let mut later = None;
        let (nets, body, names) = match child.filter(|_| self.r.below(2) == 0) {
            Some(m) => {
                let (nets, list, mut names) = self.connections(m, 1);
                let nets = nets.replace("; ", ";\n    ");
                names
                    .iter_mut()
                    .for_each(|n| n.0 = format!("{scope}{}", n.0));
                for (n, w) in &m.inside {
                    if self.r.below(3) == 0 {
                        names.push((format!("{scope}u.{n}"), *w));
                    }
                }
                self.changing(m, &format!("{scope}u"));
                later = Some((m, format!("{scope}u")));
                let set = self.set_parameter(m);
                (nets, format!("{} {set}u ({list});", m.name), names)
            }
            None => {
                let (text, names) = self.block(&scope);
                (String::new(), text, names)
            }
        };
        self.item(format!(
            "for (genvar i = 0; i < {count}; i++) begin : {g} {nets}{body} end"
        ));
        if let Some((m, path)) = later {
            self.start_below(m, &path);
        }
        for (n, w) in names {
            self.ready(&n, w);
        }
    }

    fn body(&mut self, below: &[Module]) {
        for _ in 0..3 + self.r.below(5) {
            match self.r.below(12) {
                0 => self.net(),
                8 => self.wired(),
                9 => self.pulled(),
                10 => self.primitive(),
                11 => self.task(),
                1 | 2 => self.register(),
                3 => self.named_block(),
                4 => self.memory(),
                5 => self.generate(below),
                _ => match below.len() as u32 {
                    0 => self.net(),
                    n => {
                        let m = below[self.r.below(n) as usize].clone();
                        self.instance(&m);
                    }
                },
            }
        }
    }

    /// The header, in one of the styles of LRM 23.2.2, and the statements
    /// that drive the outputs.
    fn header(&mut self) {
        let mut m = std::mem::take(&mut self.module);
        // Icarus leaves open inputs of such a header without their value.
        let old = self.r.below(3) == 0 && !m.needs_types() && m.drive.is_none();
        let mut ports = vec![(String::from("input"), String::from("clk"), 1)];
        ports.extend(
            m.inputs
                .iter()
                .map(|(n, w)| ("input".into(), n.clone(), *w)),
        );
        ports.extend(
            m.outputs
                .iter()
                .map(|(n, w)| ("output".into(), n.clone(), *w)),
        );
        if let Some(w) = m.pad {
            ports.push(("input".into(), "oe".into(), 1));
            ports.push(("inout".into(), "pad".into(), w));
        }
        let (mut list, mut declared) = (Vec::new(), Vec::new());
        for (dir, n, w) in ports {
            if !old {
                let net = if dir == "output" { "logic" } else { "wire" };
                list.push(format!("{dir} {net} {}{n}", range(w)));
            } else if w > 1 && self.r.below(2) == 0 {
                let low = 1 + self.r.below(w - 1);
                // LRM 23.2.2.1: a net of the module may have the name of the port.
                let part = match self.r.below(2) {
                    0 => n.clone(),
                    _ => format!("{n}_l"),
                };
                list.push(format!(".{n}({{{n}_h, {part}}})"));
                declared.push(format!(
                    "{dir} {}{n}_h; {dir} {}{part};",
                    range(w - low),
                    range(low)
                ));
                declared.push(match dir.as_str() {
                    "output" => format!(
                        "wire {}{n}_all; assign {{{n}_h, {part}}} = {n}_all;",
                        range(w)
                    ),
                    _ => format!("wire {}{n}_all = {{{n}_h, {part}}};", range(w)),
                });
                let all = |s: &String| rename(s, &n, &format!("{n}_all"));
                m.items = m.items.iter().map(all).collect();
                for (inside, _) in &mut m.inside {
                    if *inside == n {
                        *inside = format!("{n}_all");
                    }
                }
                if dir == "inout" {
                    let drive = m.items.last_mut().unwrap();
                    let parts = format!("assign {{pad_h, {part}}}");
                    *drive = drive.replace("assign pad_all", &parts);
                }
            } else {
                list.push(n.clone());
                declared.push(format!("{dir} {}{n};", range(w)));
            }
        }
        for (n, w, kind) in &m.optional {
            list.push(match kind {
                Optional::Default(v) => format!("input logic {}{n} = {w}'d{v}", range(*w)),
                Optional::Pull(high) => format!("input tri{} {}{n}", u32::from(*high), range(*w)),
            });
        }
        if m.pair.is_some() {
            let ty = format!("{}_types::pair_t", m.name);
            list.push(format!("input {ty} pi, output {ty} po"));
        }
        if let Some(w) = m.list {
            let r = range(w);
            list.push(format!("input logic {r}vi [0:1], output logic {r}vo [0:1]"));
        }
        let parameter = match m.parameter {
            true => "#(parameter [3:0] P = 5) ",
            false => "",
        };
        m.header = format!("module {} {parameter}({});", m.name, list.join(", "));
        for d in declared {
            let _ = write!(m.header, "\n  {d}");
        }
        self.module = m;
    }
}

/// Replaces a name that is not part of another one, of a path or a port.
fn rename(text: &str, from: &str, to: &str) -> String {
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '.';
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find(from) {
        let (before, after) = (&rest[..at], &rest[at + from.len()..]);
        let alone = !before.ends_with(word)
            && !after.starts_with(|c: char| c.is_alphanumeric() || c == '_');
        out += before;
        out += if alone { to } else { from };
        rest = after;
    }
    out + rest
}

/// A design whose modules have names that start with `start`.
fn random_case(r: &mut Random, start: &str) -> Case {
    let mut modules: Vec<Module> = Vec::new();
    let count = 2 + r.below(3);
    for k in 0..count {
        let top = k + 1 == count;
        let mut w = Writer {
            r,
            pool: Vec::new(),
            module: Module::default(),
            count: 0,
            start,
            plain: false,
        };
        w.module.name = match top {
            true => format!("{start}top"),
            false => format!("{start}m{k}"),
        };
        if top {
            w.module.inputs = vec![("a".into(), 8), ("s".into(), 1)];
        } else {
            for n in ["a", "b", "c"].iter().take(1 + w.r.below(3) as usize) {
                let width = w.width();
                w.module.inputs.push(((*n).into(), width));
            }
            w.module.pad = (w.r.below(4) == 0).then(|| w.width());
            w.module.parameter = w.r.below(3) == 0;
            w.module.drive = (w.r.below(6) == 0).then(|| w.r.below(2) == 1);
            // Icarus refuses `tri0` and `tri1` under `` `unconnected_drive``.
            if w.module.drive.is_none() && w.r.below(4) == 0 {
                let (width, high) = (w.width(), w.r.below(2) == 1);
                w.module
                    .optional
                    .push(("pull".into(), width, Optional::Pull(high)));
            }
            if w.r.below(4) == 0 {
                let width = w.width();
                let value = w.r.below(1 << width);
                w.module
                    .optional
                    .push(("def".into(), width, Optional::Default(value)));
            }
            w.module.pair = (w.r.below(5) == 0).then(|| (w.width(), w.width()));
            w.module.list = (w.r.below(6) == 0).then(|| w.width());
        }
        w.pool.clone_from(&w.module.inputs);
        let optional = w.module.optional.iter();
        w.pool
            .extend(optional.map(|(n, width, _)| (n.clone(), *width)));
        if let Some((hi, lo)) = w.module.pair {
            w.pool.extend([("pi.hi".into(), hi), ("pi.lo".into(), lo)]);
            let package = format!("{}_types", w.module.name);
            w.module.outside.push(format!(
                "package {package};\n  typedef struct packed {{logic {}hi; logic {}lo;}} pair_t;\nendpackage\n",
                range(hi),
                range(lo)
            ));
        }
        if let Some(width) = w.module.list {
            w.pool
                .extend([("vi[0]".into(), width), ("vi[1]".into(), width)]);
        }
        if !top && w.r.below(3) == 0 {
            w.pool.push((format!("{start}top.s"), 1));
        }
        if w.module.parameter {
            w.pool.push(("P".into(), 4));
        }
        w.body(&modules);
        for n in ["x", "y", "z"].iter().take(1 + w.r.below(3) as usize) {
            let width = if top { 8 } else { w.width() };
            let mut e = w.expression(2);
            let changing = w.module.changing.len() as u32;
            if top && changing > 0 {
                let (name, _) = &w.module.changing[w.r.below(changing) as usize];
                e = format!("({e} ^ {name})");
            }
            w.item(format!("assign {n} = {e};"));
            w.module.outputs.push(((*n).into(), width));
        }
        if let Some((hi, lo)) = w.module.pair {
            let (a, b) = (w.expression(1), w.expression(1));
            w.item(format!("assign po = {{{hi}'({a}), {lo}'({b})}};"));
        }
        if let Some(width) = w.module.list {
            let (a, b) = (w.expression(1), w.expression(1));
            w.item(format!(
                "assign vo[0] = {width}'({a}) ^ {width}'d0; assign vo[1] = {width}'({b}) ^ {width}'d0;"
            ));
        }
        if let Some(width) = w.module.pad {
            let e = w.expression(1);
            w.item(format!(
                "assign pad = oe ? {width}'({e}) : {{{width}{{1'bz}}}};"
            ));
        }
        w.header();
        modules.push(w.module);
    }
    Case { modules }
}

/// The Verilog of the netlist of a design, as it is and after edits that do not
/// change what it does.
fn netlists(cases: &[Case], text: &str) -> Vec<(&'static str, String)> {
    let mut sources = verilox::Sources::default();
    sources.texts.push(("design.sv".into(), text.into()));
    let netlist = verilox::compile(&sources).unwrap().netlist().unwrap();
    // A module with a default of a port is held as text.
    let modules = cases.iter().flat_map(|c| &c.modules);
    let is_default = |o: &(String, u32, Optional)| matches!(o.2, Optional::Default(_));
    let text: Vec<&Module> = modules
        .filter(|m| m.optional.iter().any(is_default))
        .collect();
    let may_be_text = |name: &str| text.iter().any(|m| name.starts_with(&m.name));
    assert!(netlist
        .modules()
        .all(|(_, m)| !m.is_text() || may_be_text(&m.name)));
    let (mut unique, mut flat) = (netlist.clone(), netlist.clone());
    for top in netlist.tops() {
        // A design in which a path names an instance is not flattened.
        let _ = unique.uniquify(top);
        let _ = flat.flatten(top);
    }
    flat.keep_only(&netlist.tops()).unwrap();
    let ids: Vec<ModuleId> = unique.modules().map(|(id, _)| id).collect();
    for m in ids {
        put_buffers(&mut unique, m);
    }
    vec![
        ("netlist", netlist.verilog()),
        ("flat", flat.verilog()),
        ("buffered", unique.verilog()),
    ]
}

/// Puts a buffer on each bit of a module that something is known to read.
fn put_buffers(n: &mut Netlist, m: ModuleId) {
    let nets: Vec<_> = n[m].nets().map(|(id, net)| (id, net.width)).collect();
    for (net, bit) in nets
        .iter()
        .flat_map(|&(id, w)| (0..w).map(move |k| (id, k)))
    {
        let on = n[m].terminals(net, bit);
        let loads = on.loads.into_iter().filter(|l| !on.drivers.contains(l));
        let loads: Vec<_> = loads.collect();
        let name = format!("fix_{}_{bit}", n[m].instances().count());
        let buffer = n.add_instance(m, "buf", &name).unwrap();
        let known = !on.drivers.is_empty() && on.unknown.is_empty();
        if !known || n.insert_buffer(m, &loads, buffer, "1", "0").is_err() {
            n.remove_instance(m, buffer).unwrap();
        }
    }
}

struct Tools {
    iverilog: OsString,
    vvp: OsString,
    yosys: OsString,
    folder: PathBuf,
}

const STEPS: u32 = 24;

impl Tools {
    fn find(name: &str) -> Option<Tools> {
        let folder = Path::new(env!("CARGO_TARGET_TMPDIR"));
        let folder = folder.join(format!("{name}-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        Some(Tools {
            iverilog: std::env::var_os("VERILOX_IVERILOG")?,
            vvp: std::env::var_os("VERILOX_VVP").unwrap_or_else(|| "vvp".into()),
            yosys: std::env::var_os("VERILOX_YOSYS")?,
            folder,
        })
    }

    fn run(&self, program: &OsString, args: &[&str]) -> Result<String, String> {
        let run = Command::new(program)
            .args(args)
            .current_dir(&self.folder)
            .output()
            .unwrap();
        let out = String::from_utf8_lossy(&run.stdout).into_owned();
        let err = String::from_utf8_lossy(&run.stderr);
        match run.status.success() {
            true => Ok(out),
            false => Err(format!("{}: {out}{err}", program.to_string_lossy())),
        }
    }

    /// The outputs of each design in `text`, a line for every step.
    fn simulate(&self, cases: &[Case], text: &str) -> Result<Vec<Vec<String>>, String> {
        let mut bench =
            String::from("module bench; reg clk = 0; reg [7:0] a = 0; reg s = 0; integer k;\n");
        let mut shown = String::new();
        for (i, c) in cases.iter().enumerate() {
            let mut list = String::from(".clk(clk), .a(a), .s(s)");
            let mut names = Vec::new();
            for (n, w) in &c.top().outputs {
                let _ = writeln!(bench, "wire [{w}-1:0] {n}{i};");
                let _ = write!(list, ", .{n}({n}{i})");
                names.push(format!("{n}{i}"));
            }
            let _ = writeln!(bench, "{} d{i} ({list});", c.top().name);
            let _ = write!(shown, "$display(\"= %b\", {{{}}}); ", names.join(", "));
        }
        let _ = writeln!(
            bench,
            "initial for (k = 0; k < {STEPS}; k = k + 1) begin a = k * 37 + (k >> 2); s = k >> 1; #1 {shown} clk = 1; #1 {shown} clk = 0; #1; end\nendmodule"
        );
        std::fs::write(self.folder.join("bench.v"), bench).unwrap();
        std::fs::write(self.folder.join("design.sv"), text).unwrap();
        self.run(
            &self.iverilog,
            &[
                "-g2012",
                "-o",
                "run.vvp",
                "-s",
                "bench",
                "bench.v",
                "design.sv",
            ],
        )?;
        let out = self.run(&self.vvp, &["-n", "run.vvp"])?;
        let lines = out.lines().filter_map(|l| l.strip_prefix("= "));
        let lines: Vec<String> = lines.map(ToString::to_string).collect();
        if lines.len() != cases.len() * STEPS as usize * 2 {
            return Err(format!("the simulation stopped: {out}"));
        }
        let of = |i| lines.iter().skip(i).step_by(cases.len()).cloned().collect();
        Ok((0..cases.len()).map(of).collect())
    }

    /// The bits that are known in the source and the same in both outputs,
    /// or what differs.
    fn compare(&self, cases: &[Case]) -> Result<u32, String> {
        let text: String = cases.iter().map(Case::text).collect();
        let built = Built::new(text.clone())?;
        let source = self.simulate(cases, &text);
        let source = source.map_err(|e| format!("source: {e}"))?;
        let elaborated = self.simulate(cases, &built.elaborated()?);
        let elaborated = elaborated.map_err(|e| format!("elaborated: {e}"))?;
        std::fs::write(self.folder.join("design.il"), built.rtlil()?).unwrap();
        self.run(
            &self.yosys,
            &[
                "-q",
                "-p",
                "read_rtlil design.il; setattr -mod -unset top; proc -noopt; opt_clean; write_verilog -noattr rtlil.v",
            ],
        )?;
        let mut rtlil = std::fs::read_to_string(self.folder.join("rtlil.v")).unwrap();
        rtlil.extend(cases.iter().map(Case::primitives));
        let rtlil = self.simulate(cases, &rtlil);
        let rtlil = rtlil.map_err(|e| format!("rtlil: {e}"))?;
        let mut outputs = vec![("elaborated", elaborated), ("rtlil", rtlil)];
        for (what, text) in netlists(cases, &text) {
            let found = self.simulate(cases, &text);
            outputs.push((what, found.map_err(|e| format!("{what}: {e}"))?));
        }
        let mut known = 0;
        for i in 0..cases.len() {
            for (what, found) in &outputs {
                for (step, (a, b)) in source[i].iter().zip(&found[i]).enumerate() {
                    let differs = |(x, y): (u8, u8)| matches!(x, b'0' | b'1') && x != y;
                    if a.bytes().zip(b.bytes()).any(differs) {
                        return Err(format!("{what}: step {step} has {b} instead of {a}"));
                    }
                }
            }
            let bits = source[i].iter().flat_map(|l| l.bytes());
            known += bits.filter(|b| matches!(b, b'0' | b'1')).count() as u32;
        }
        Ok(known)
    }

    /// The design as gates in its hierarchy, and as edited netlists.
    fn compare_netlists(&self, cases: &[Case]) -> Result<u32, (usize, String)> {
        let whole = |e: String| (0, e);
        let text: String = cases.iter().map(Case::text).collect();
        let built = Built::new(text).map_err(whole)?;
        std::fs::write(self.folder.join("design.il"), built.rtlil().map_err(whole)?).unwrap();
        for script in [
            "read_verilog +/simcells.v; proc; write_verilog -noattr cells.v",
            "read_rtlil design.il; setattr -mod -unset top; proc; memory; opt_clean; techmap; simplemap; opt_clean; write_verilog -noattr -noexpr gates.v",
        ] {
            self.run(&self.yosys, &["-q", "-p", script]).map_err(whole)?;
        }
        let read = |name: &str| std::fs::read_to_string(self.folder.join(name)).unwrap();
        // Without a start value nothing would ever be known.
        let mut cells = read("cells.v").replace("reg Q;", "reg Q = 0;");
        cells.extend(cases.iter().map(Case::primitives));
        let gates = read("gates.v");
        let mut sources = verilox::Sources::default();
        sources.texts.push(("gates.v".to_string(), gates.clone()));
        sources.blackbox_unknown = true;
        let netlist = verilox::compile(&sources).unwrap().netlist();
        let netlist = netlist.map_err(|e| whole(e.to_string()))?;
        if let Some((_, m)) = netlist.modules().find(|(_, m)| m.is_text()) {
            return Err(whole(format!("{} is text", m.name)));
        }
        let (mut unique, mut flat) = (netlist.clone(), netlist.clone());
        for top in netlist.tops() {
            unique.uniquify(top).map_err(|e| whole(e.to_string()))?;
            flat.flatten(top).map_err(|e| whole(e.to_string()))?;
        }
        flat.keep_only(&netlist.tops()).unwrap();
        let first = self.simulate(cases, &format!("{gates}{cells}"));
        let first = first.map_err(|e| (0, format!("gates: {e}")))?;
        for (what, n) in [("unique", unique), ("flat", flat)] {
            let found = self.simulate(cases, &format!("{}{cells}", n.verilog()));
            let found = found.map_err(|e| (0, format!("{what}: {e}")))?;
            for (i, (a, b)) in first.iter().zip(&found).enumerate() {
                if let Some(step) = (0..a.len()).find(|&k| a[k] != b[k]) {
                    let (a, b) = (&a[step], &b[step]);
                    return Err((i, format!("{what}: step {step} has {b} instead of {a}")));
                }
            }
        }
        let bits = first.iter().flatten().flat_map(|l| l.bytes());
        Ok(bits.filter(|b| matches!(b, b'0' | b'1')).count() as u32)
    }

    /// The design without the items that the failure does not need.
    fn reduced(&self, case: &Case) -> String {
        let wrong = |c: &Case| self.compare(std::slice::from_ref(c)).err();
        let kind = |what: &str| {
            let letters = what.chars().filter(|c| !c.is_ascii_digit());
            letters.take(60).collect::<String>()
        };
        let Some(first) = wrong(case) else {
            return String::from("only with the other designs");
        };
        let mut best = (case.clone(), first);
        let mut again = true;
        while again {
            again = false;
            for m in 0..best.0.modules.len() {
                let mut at = 0;
                while at < best.0.modules[m].items.len() {
                    let mut less = best.0.clone();
                    less.modules[m].items.remove(at);
                    match wrong(&less).filter(|w| kind(w) == kind(&best.1)) {
                        Some(what) => {
                            best = (less, what);
                            again = true;
                        }
                        None => at += 1,
                    }
                }
            }
        }
        format!("{}\n{}", best.1, best.0.text())
    }
}

/// Designs that are simulated together.
const BATCH: u32 = 20;

#[test]
#[ignore = "needs Icarus Verilog in VERILOX_IVERILOG and Yosys in VERILOX_YOSYS"]
fn outputs_simulate_like_the_source() {
    let Some(tools) = Tools::find("hierarchy") else {
        eprintln!("skipped: no VERILOX_IVERILOG or no VERILOX_YOSYS");
        return;
    };
    let seed = number("VERILOX_SEED", 5);
    let count = number("VERILOX_CASES", 200).div_ceil(BATCH) * BATCH;
    let mut known = 0;
    for from in (0..count).step_by(BATCH as usize) {
        let seed = seed.wrapping_add(from / BATCH);
        let mut r = Random(seed);
        let cases: Vec<Case> = (0..BATCH)
            .map(|i| random_case(&mut r, &format!("d{i}_")))
            .collect();
        known += match tools.compare(&cases) {
            Ok(known) => u64::from(known),
            Err(what) => {
                let one = |c: &&Case| tools.compare(std::slice::from_ref(c)).is_err();
                match cases.iter().find(one) {
                    Some(c) => panic!("seed {seed}: {}", tools.reduced(c)),
                    None => panic!("seed {seed}, only together: {what}"),
                }
            }
        };
    }
    std::fs::remove_dir_all(&tools.folder).unwrap();
    let least = u64::from(count) * u64::from(STEPS) * 8;
    assert!(known > least, "only {known} known bits");
}

#[test]
#[ignore = "needs Icarus Verilog in VERILOX_IVERILOG and Yosys in VERILOX_YOSYS"]
fn edited_netlists_simulate_like_the_gates() {
    let Some(tools) = Tools::find("netlists") else {
        eprintln!("skipped: no VERILOX_IVERILOG or no VERILOX_YOSYS");
        return;
    };
    let seed = number("VERILOX_SEED", 5);
    let count = number("VERILOX_CASES", 200).div_ceil(5 * BATCH) * BATCH;
    let mut known = 0;
    for from in (0..count).step_by(BATCH as usize) {
        let seed = seed.wrapping_add(from / BATCH);
        let mut r = Random(seed);
        let cases: Vec<Case> = (0..BATCH)
            .map(|i| random_case(&mut r, &format!("d{i}_")))
            .collect();
        match tools.compare_netlists(&cases) {
            Ok(bits) => known += u64::from(bits),
            Err((i, what)) => panic!("seed {seed}: {what}\n{}", cases[i].text()),
        }
    }
    std::fs::remove_dir_all(&tools.folder).unwrap();
    let least = u64::from(count) * u64::from(STEPS) * 8;
    assert!(known > least, "only {known} known bits");
}
