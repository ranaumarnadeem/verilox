// SPDX-License-Identifier: Apache-2.0
//! The dataflow of random procedures against the constant evaluation of the
//! same text, and what cones say about single bits against changing them.

#![allow(clippy::unwrap_used, clippy::panic)] // every function here is test code

use std::collections::BTreeSet;
use std::fmt::Write;

use verilox_analysis::{analyze, Dataflow, Node, SignalBits};
use verilox_const::{Bit, LogicVec};
use verilox_elab::{elaborate, Design, Instance, Options, ParamValue, SignalId, Value};
use verilox_hir::internal::{library, Input};
use verilox_span::SourceDb;
use verilox_syntax::{parse, preprocess, ParseOptions};

struct Random(u32);

impl Random {
    fn below(&mut self, n: u32) -> u32 {
        self.0 = self.0.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        (self.0 >> 16) % n
    }

    fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.below(from.len() as u32) as usize]
    }
}

fn expression(r: &mut Random, depth: u32, names: &[&str]) -> String {
    if depth == 0 || r.below(6) == 0 {
        return match r.below(5) {
            0 => format!("{}[{}:1]", r.pick(names), 1 + r.below(2)),
            1 => r
                .pick(&["2'd2", "4'sd5", "-3", "3'sb101", "1'b1", "'1"])
                .into(),
            _ => r.pick(names).into(),
        };
    }
    let mut sub = || expression(r, depth - 1, names);
    let (a, b, c) = (sub(), sub(), sub());
    let binary = [
        "+", "-", "*", "&", "|", "^", "~^", "<", ">=", "==", "!=", "&&", "||", "/", "%",
    ];
    match r.below(12) {
        0 => format!("({} ? {b} : {c})", r.pick(&["a[0]", "(a > b)", "c"])),
        1 => format!(
            "{{{}, {}[1:0], {}}}",
            r.pick(names),
            r.pick(names),
            r.pick(names)
        ),
        2 => format!("{{2{{{}}}}}", r.pick(names)),
        3 => format!("{}({a})", r.pick(&["~", "-", "&", "|", "^", "!", "~|"])),
        4 => format!("({a} {} {})", r.pick(&["<<", ">>", ">>>"]), r.below(6)),
        5 => format!("({a} {} c)", r.pick(&["<<", ">>", ">>>"])),
        6 => format!("{}({a})", r.pick(&["$signed", "$unsigned", "4'", "7'"])),
        _ => format!("({a} {} {b})", r.pick(&binary)),
    }
}

fn body(r: &mut Random) -> String {
    let own = ["a", "b", "c"];
    let all = ["a", "b", "c", "t"];
    let (e, f) = (expression(r, 2, &own), expression(r, 3, &all));
    match r.below(8) {
        0 => format!("t = {e}; y = {f};"),
        3 => format!("t = {e}; y = {f}; y[a[1:0]] = {e}; t[b[1:0]] = {f}; y = y ^ t;"),
        4 => format!("t = {e}; y = {f}; y[b[1:0] +: 2] = {e}; y[2:1] = t[c[1:0] +: 2];"),
        5 => format!("t = {e}; y = {e}; if (a[0]) y[c[1:0] -: 2] = t[a[2:1]] + {f};"),
        6 => format!(
            "t = {e}; casez (b[2:0]) 3'b1?0: y = {f}; 3'b?01: begin y = {e}; y[t[1:0]] = {f}; end default: y = t; endcase"
        ),
        1 => format!("t = {e}; if (a[1]) y = {f}; else y = {e};"),
        2 => format!("t = {e}; y = {f}; if (b[0]) y[2:1] = {e}; else t = y;"),
        _ => format!(
            "t = {e}; case (b[1:0]) 0: y = {f}; 1, 2: y = t; default: begin y = {e}; y = y {} t; end endcase",
            r.pick(&["+", "^", "*"])
        ),
    }
}

fn own_type(r: &mut Random) -> String {
    format!("logic {} [{}:0]", r.pick(&["signed", ""]), 2 + r.below(5))
}

/// Value of `n` with its operands extended as the documentation of `Node`
/// says.
fn value(n: &Node, signal: &dyn Fn(SignalId) -> LogicVec) -> LogicVec {
    let zero_extended = |n: &Node, width: u32| value(n, signal).resize(width);
    let at = |index: &Node, stride: i64, bias: i64| {
        let index = value(index, signal).with_signed(false).to_i64();
        index.map(|i| i * stride + bias)
    };
    let v = match n {
        Node::Const(v) => v.clone(),
        Node::Signal {
            signal: s,
            lsb,
            width,
            ..
        } => signal(*s).part_select(Some(i64::from(*lsb)), *width),
        Node::Slice {
            base, lsb, width, ..
        } => zero_extended(base, lsb + width).part_select(Some(i64::from(*lsb)), *width),
        Node::Dynamic {
            signal: s,
            index,
            width,
            stride,
            bias,
            ..
        } => signal(*s).part_select(at(index, *stride, *bias), *width),
        Node::Select {
            base,
            index,
            width,
            stride,
            bias,
            ..
        } => value(base, signal).part_select(at(index, *stride, *bias), *width),
        Node::Mux {
            cond,
            then_value,
            else_value,
            ..
        } => match value(cond, signal).to_bool() {
            Some(true) => zero_extended(then_value, n.width().unwrap()),
            Some(false) => zero_extended(else_value, n.width().unwrap()),
            None => panic!("unknown condition in {n:?}"),
        },
        Node::Op {
            op,
            args,
            width,
            signed,
            ..
        } => {
            let own: Vec<LogicVec> = args.iter().map(|a| value(a, signal)).collect();
            let widest = own.iter().map(LogicVec::width).max().unwrap_or(0);
            let wide = |i: usize, to: u32| own[i].clone().with_signed(*signed).resize(to);
            let (x, y) = (|| wide(0, *width), || wide(1, *width));
            let (l, r) = (|| wide(0, widest), || wide(1, widest));
            match (op.as_str(), own.len()) {
                ("{}", _) => LogicVec::concat(&own).unwrap(),
                ("+", 2) => x().add(&y()),
                ("-", 2) => x().sub(&y()),
                ("*", 2) => x().mul(&y()),
                ("/", 2) => x().div(&y()),
                ("%", 2) => x().rem(&y()),
                ("&", 2) => x().and(&y()),
                ("|", 2) => x().or(&y()),
                ("^", 2) => x().xor(&y()),
                ("~^", 2) => x().xnor(&y()),
                ("<", 2) => l().lt(&r()),
                (">=", 2) => l().ge(&r()),
                (">", 2) => l().gt(&r()),
                ("==", 2) => l().logic_eq(&r()),
                ("==?", 2) => l().wildcard_eq(&r()),
                ("!=", 2) => l().logic_ne(&r()),
                ("&&", 2) => own[0].logical_and(&own[1]),
                ("||", 2) => own[0].logical_or(&own[1]),
                ("<<", 2) => x().shl(&own[1]),
                (">>", 2) => x().shr(&own[1]),
                (">>>", 2) => x().ashr(&own[1]),
                ("~", 1) => x().not(),
                ("-", 1) => x().neg(),
                ("&", 1) => own[0].reduce_and(),
                ("|", 1) => own[0].reduce_or(),
                ("^", 1) => own[0].reduce_xor(),
                ("~|", 1) => own[0].reduce_nor(),
                ("!", 1) => own[0].logical_not(),
                ("$signed" | "$unsigned", 1) => own[0].clone(),
                (op, 1) if op.starts_with('{') => {
                    let count = op.trim_matches(['{', '}']).parse().unwrap();
                    own[0].replicate(count).unwrap()
                }
                other => panic!("operator {other:?}"),
            }
        }
        other => panic!("value {other:?}"),
    };
    assert_eq!(Some(v.width()), n.width(), "{n:?}");
    v.with_signed(false)
}

fn signal(inst: &Instance, id: SignalId, name: &str) -> SignalId {
    let index = inst.signals.iter().position(|s| s.name == name);
    SignalId::new(id.instance(), index.unwrap())
}

fn drive(df: &Dataflow, y: SignalId, width: u32, inputs: &[(SignalId, LogicVec)]) -> LogicVec {
    let of = |s: SignalId| inputs.iter().find(|i| i.0 == s).unwrap().1.clone();
    let mut out = LogicVec::xs(width);
    for d in df.drivers_of(y) {
        let v = value(&d.value, &of).resize(d.width);
        (0..d.width).for_each(|b| out.set(d.lsb + b, v.get(b)));
    }
    out
}

fn design(text: String) -> (Design, Dataflow) {
    let mut db = SourceDb::new();
    let file = db.add("random.sv", text);
    let pp = preprocess(&mut db, file, &verilox_syntax::Options::default());
    let tree = parse(&db, &pp, &ParseOptions::default());
    let input = Input {
        file,
        pp: &pp,
        parse: &tree,
        library: false,
    };
    let lib = library(&[input]);
    let design = elaborate(&lib, &Options::default());
    let all = pp
        .diagnostics
        .iter()
        .chain(&tree.diagnostics)
        .chain(&design.diagnostics);
    let errors: Vec<String> = all
        .filter(|d| d.severity() == verilox_diag::Severity::Error)
        .map(|d| d.render(&db))
        .collect();
    assert!(errors.is_empty(), "{}", errors.join("\n"));
    let df = analyze(&design);
    (design, df)
}

#[test]
fn dataflow_matches_constant_evaluation() {
    let mut r = Random(5);
    let mut text = String::new();
    let mut bodies = Vec::new();
    for i in 0..600 {
        let types: Vec<String> = (0..5).map(|_| own_type(&mut r)).collect();
        let [a, b, c, t, y] = types.as_slice() else {
            return;
        };
        let body = body(&mut r);
        let inputs: Vec<u32> = (0..3).map(|_| r.below(128)).collect();
        let _ = write!(
            text,
            "module m{i} (input {a} a, input {b} b, input {c} c, output {y} y);
               function automatic {y} f(input {a} a, input {b} b, input {c} c);
                 {t} t; {y} y;
                 begin {body} return y; end
               endfunction
               localparam {a} A = {}; localparam {b} B = {}; localparam {c} C = {};
               localparam {y} Y = f(A, B, C);
               {t} t;
               always_comb begin {body} end
             endmodule\n",
            inputs[0], inputs[1], inputs[2]
        );
        bodies.push(format!("{types:?} {inputs:?} {body}"));
    }
    let (design, df) = design(text);
    let mut modules = Vec::new();
    let mut given: Vec<(SignalBits, LogicVec)> = Vec::new();
    for &top in &design.tops {
        let inst = &design[top];
        let id = SignalId::new(top, 0);
        let constant = |name: &str| {
            let p = inst.params.iter().find(|p| p.name == name).unwrap();
            match &p.value {
                ParamValue::Value(Value::Logic(v), _) => v.clone().with_signed(false),
                other => panic!("{other:?}"),
            }
        };
        let inputs: Vec<(SignalId, LogicVec)> = [("a", "A"), ("b", "B"), ("c", "C")]
            .iter()
            .map(|(s, p)| (signal(inst, id, s), constant(p)))
            .collect();
        for (s, v) in &inputs {
            for bit in 0..v.width() {
                let value = v.part_select(Some(i64::from(bit)), 1);
                given.push((SignalBits::new(*s, bit, 1), value));
            }
        }
        let body = &bodies[inst.definition[1..].parse::<usize>().unwrap()];
        modules.push((body, signal(inst, id, "y"), constant("Y"), inputs));
    }
    let all_held = df.with_constants(&given);
    given.retain(|_| r.below(3) > 0);
    let some_held = df.with_constants(&given);
    let mut flips = 0;
    for (body, y, expected, mut inputs) in modules {
        let width = expected.width();
        let found = drive(&df, y, width, &inputs);
        assert_eq!(
            found.to_binary_string(),
            expected.to_binary_string(),
            "{body}"
        );
        for d in all_held.drivers_of(y) {
            let bits = expected.part_select(Some(i64::from(d.lsb)), d.width);
            if bits.is_known() {
                assert_eq!(d.value, Node::Const(bits), "{body}");
            }
        }
        let held = drive(&some_held, y, width, &inputs);
        assert_eq!(held, found, "some bits held of {body}");
        let cones: Vec<Vec<SignalBits>> = (0..width)
            .map(|b| {
                let bit = SignalBits::new(y, b, 1);
                df.fan_in_bits(bit, &BTreeSet::new()).bits
            })
            .collect();
        for i in 0..inputs.len() {
            for bit in 0..inputs[i].1.width() {
                let old = inputs[i].1.get(bit);
                let new = if old == Bit::One { Bit::Zero } else { Bit::One };
                inputs[i].1.set(bit, new);
                let changed = drive(&df, y, width, &inputs);
                inputs[i].1.set(bit, old);
                for b in (0..width).filter(|b| changed.get(*b) != found.get(*b)) {
                    let has = cones[b as usize].iter().any(|c| {
                        c.signal == inputs[i].0 && (c.lsb..c.lsb + c.width).contains(&bit)
                    });
                    assert!(has, "input {i} bit {bit} changes bit {b} of {body}");
                    flips += 1;
                }
            }
        }
    }
    assert!(flips > 2000, "{flips}");
}
