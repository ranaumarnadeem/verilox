// SPDX-License-Identifier: Apache-2.0
use std::collections::BTreeSet;
use std::fmt::Write;

use serde_json::{json, Map, Value as Json};
use verilox_const::LogicVec;
use verilox_elab::ir::{Edge, ProcessKind};
use verilox_elab::{Design, SignalId, SignalKind};
use verilox_span::Span;

use crate::dataflow::{Dataflow, DriverKind, Origin};
use crate::fsm::state_machines;
use crate::node::{signal_name, Node};

fn kind_text(k: DriverKind) -> &'static str {
    match k {
        DriverKind::Comb => "comb",
        DriverKind::Register => "register",
        DriverKind::Latch => "latch",
        DriverKind::Memory => "memory",
        DriverKind::Initial => "initial",
    }
}

fn edge_text(e: Edge) -> &'static str {
    match e {
        Edge::Pos => "posedge",
        Edge::Neg => "negedge",
        Edge::Both => "edge",
        Edge::Any => "change",
    }
}

fn origin_text(o: &Origin, design: &Design) -> String {
    match o {
        Origin::Process { kind, .. } => match kind {
            ProcessKind::Continuous => "assign",
            ProcessKind::Always => "always",
            ProcessKind::AlwaysComb => "always_comb",
            ProcessKind::AlwaysFf => "always_ff",
            ProcessKind::AlwaysLatch => "always_latch",
            ProcessKind::Initial => "initial",
            ProcessKind::Final => "final",
        }
        .to_string(),
        Origin::PortIn { inst, port } | Origin::PortOut { inst, port } => {
            format!("port {}.{port}", design.instances[*inst].path)
        }
        Origin::Cell { inst, port } => format!("cell {}.{port}", design.instances[*inst].path),
        Origin::MemoryWrite => "memory write".to_string(),
        Origin::External => "input".to_string(),
    }
}

/// The dataflow as JSON (schema version 1, documented in
/// `tests/reference/README.md`). `loc` renders a source location.
pub fn to_json(design: &Design, df: &Dataflow, loc: &dyn Fn(Span) -> String) -> String {
    let name = |s: SignalId| signal_name(design, s, 0, u32::MAX);
    let text = |n: &Node| n.text(&|s, lsb, w| signal_name(design, s, lsb, w));
    let names = |set: BTreeSet<SignalId>| -> Vec<String> { set.into_iter().map(name).collect() };
    let mut signals = Vec::new();
    for id in design.preorder() {
        let inst = &design.instances[id];
        for (index, s) in inst.signals.iter().enumerate() {
            let sig = SignalId { inst: id, index };
            let mut o = Map::new();
            o.insert("name".into(), json!(name(sig)));
            o.insert(
                "kind".into(),
                json!(match s.kind {
                    SignalKind::Net => "net",
                    SignalKind::Var => "var",
                }),
            );
            o.insert("width".into(), json!(s.ty.width()));
            if let Some(p) = inst.port(&s.name) {
                o.insert("port".into(), json!(p.direction.as_str()));
            }
            signals.push(Json::Object(o));
        }
    }
    let drivers: Vec<Json> = df
        .drivers
        .iter()
        .map(|d| {
            json!({
                "signal": name(d.sig),
                "lsb": d.lsb,
                "width": d.width,
                "kind": kind_text(d.kind),
                "origin": origin_text(&d.origin, design),
                "location": loc(d.span),
                "value": text(&d.value),
                "reads": names(d.value.signals().into_iter().collect()),
            })
        })
        .collect();
    let registers: Vec<Json> = df
        .registers
        .iter()
        .map(|r| {
            let d = &df.drivers[r.driver];
            let mut o = Map::new();
            o.insert(
                "signal".into(),
                json!(signal_name(design, d.sig, d.lsb, d.width)),
            );
            if let Some((c, e)) = r.clock {
                o.insert("clock".into(), json!(name(c)));
                o.insert("edge".into(), json!(edge_text(e)));
            }
            for (key, rs) in [
                ("async_reset", &r.async_reset),
                ("sync_reset", &r.sync_reset),
            ] {
                if let Some(rs) = rs {
                    o.insert(
                        key.into(),
                        json!({"when": text(&rs.cond), "value": text(&rs.value)}),
                    );
                }
            }
            o.insert(
                "enables".into(),
                json!(r.enables.iter().map(text).collect::<Vec<_>>()),
            );
            o.insert("next".into(), json!(text(&r.next)));
            Json::Object(o)
        })
        .collect();
    let latches: Vec<Json> = df
        .latches
        .iter()
        .map(|l| {
            let d = &df.drivers[l.driver];
            json!({
                "signal": signal_name(design, d.sig, d.lsb, d.width),
                "value": text(&d.value),
                "intended": l.intended,
            })
        })
        .collect();
    let memories: Vec<Json> = df
        .memories
        .iter()
        .map(|m| {
            json!({
                "signal": name(m.sig),
                "writes": m.writes.iter().map(|w| json!({
                    "clock": w.clock.map(|(c, _)| name(c)),
                    "enables": w.enables.iter().map(text).collect::<Vec<_>>(),
                    "address": text(&w.addr),
                    "data": text(&w.data),
                })).collect::<Vec<_>>(),
                "reads": m.reads.iter().map(|r| json!({
                    "address": text(&r.addr),
                    "dest": name(r.dest),
                    "synchronous": r.synchronous,
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    let fsms: Vec<Json> = state_machines(design, df)
        .iter()
        .map(|m| {
            let state = |v: &LogicVec| m.state_name(design, v);
            let transitions: Vec<Json> = m
                .transitions
                .iter()
                .map(|t| {
                    json!({
                        "from": state(&t.from),
                        "to": state(&t.to),
                        "when": t.conds.iter().map(text).collect::<Vec<_>>(),
                    })
                })
                .collect();
            json!({
                "signal": name(m.state),
                "states": m.states.iter().map(state).collect::<Vec<_>>(),
                "reset": m.reset.as_ref().map(state),
                "transitions": transitions,
            })
        })
        .collect();
    let doc = json!({
        "schema": 1,
        "signals": signals,
        "drivers": drivers,
        "registers": registers,
        "latches": latches,
        "memories": memories,
        "state_machines": fsms,
    });
    let mut out = serde_json::to_string_pretty(&doc).unwrap_or_default();
    out.push('\n');
    out
}

/// Signal dependency graph in Graphviz DOT: an edge from each signal a
/// driver reads to the signal it drives; registers are boxes.
pub fn to_dot(design: &Design, df: &Dataflow) -> String {
    let name = |s: SignalId| signal_name(design, s, 0, u32::MAX);
    let mut nodes = BTreeSet::new();
    let mut edges = BTreeSet::new();
    let mut regs = BTreeSet::new();
    for d in &df.drivers {
        nodes.insert(d.sig);
        if matches!(d.kind, DriverKind::Register | DriverKind::Memory) {
            regs.insert(d.sig);
        }
        for s in d.value.signals() {
            nodes.insert(s);
            edges.insert((s, d.sig));
        }
    }
    let mut out = String::from("digraph dataflow {\n  rankdir=LR;\n");
    for n in &nodes {
        let shape = if regs.contains(n) { "box" } else { "ellipse" };
        let _ = writeln!(out, "  \"{}\" [shape={shape}];", name(*n));
    }
    for (a, b) in &edges {
        let _ = writeln!(out, "  \"{}\" -> \"{}\";", name(*a), name(*b));
    }
    out.push_str("}\n");
    out
}
