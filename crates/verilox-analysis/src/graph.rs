// SPDX-License-Identifier: Apache-2.0
use std::collections::BTreeSet;
use std::fmt::Write;

use serde_json::{json, Map, Value as Json};
use verilox_const::LogicVec;
use verilox_elab::ir::Edge;
use verilox_elab::{Design, SignalId};
use verilox_span::Span;

use crate::dataflow::{Dataflow, DriverKind, Origin};
use crate::fsm::state_machines_of;
use crate::node::{node_text, signal_name, write_signal, NodeRef};
use crate::stored::net_names;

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
        Origin::Process { kind, .. } => kind.as_str().to_string(),
        Origin::PortIn {
            instance: inst,
            port,
        }
        | Origin::PortOut {
            instance: inst,
            port,
        } => {
            format!("port {}.{port}", design[*inst].path)
        }
        Origin::Cell {
            instance: inst,
            port,
        } => format!("cell {}.{port}", design[*inst].path),
        Origin::MemoryWrite => "memory write".to_string(),
        Origin::External => "input".to_string(),
    }
}

/// The dataflow as JSON, format `verilox-dataflow`, schema version 1, as
/// the guide's JSON chapter describes. `loc` renders a source location.
pub fn to_json(design: &Design, df: &Dataflow, loc: &dyn Fn(Span) -> String) -> String {
    let name = |s: SignalId| signal_name(design, s, 0, u32::MAX);
    let text = |n: &NodeRef| node_text(design, n);
    let names = |set: BTreeSet<SignalId>| -> Vec<String> { set.into_iter().map(name).collect() };
    let mut signals = Vec::new();
    for id in design.preorder() {
        let inst = &design[id];
        for (index, s) in inst.signals.iter().enumerate() {
            let sig = SignalId::new(id, index);
            let mut o = Map::new();
            o.insert("name".into(), json!(name(sig)));
            o.insert("kind".into(), json!(s.kind.as_str()));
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
                "signal": name(d.signal),
                "lsb": d.lsb,
                "width": d.width,
                "kind": d.kind.as_str(),
                "origin": origin_text(&d.origin, design),
                "location": loc(d.span),
                "value": text(&d.value),
                "reads": names(d.value.signals().into_iter().collect()),
            })
        })
        .collect();
    let stored = df.all_stored();
    let registers: Vec<Json> = df
        .registers
        .iter()
        .zip(&stored)
        .map(|(r, stored)| {
            let nets = net_names(design, stored);
            let d = &df.drivers[r.driver];
            let mut o = Map::new();
            o.insert(
                "signal".into(),
                json!(signal_name(design, d.signal, d.lsb, d.width)),
            );
            if !nets.is_empty() {
                o.insert("nets".into(), json!(nets));
            }
            if let Some(c) = &r.clock {
                o.insert("clock".into(), json!(text(&c.value)));
                o.insert("edge".into(), json!(edge_text(c.edge)));
            }
            for (key, rs) in [
                ("async_reset", &r.async_reset),
                ("sync_reset", &r.sync_reset),
            ] {
                if let Some(rs) = rs {
                    o.insert(
                        key.into(),
                        json!({"when": text(&rs.when), "value": text(&rs.value)}),
                    );
                }
            }
            if !r.other_resets.is_empty() {
                let others = r.other_resets.iter();
                let others =
                    others.map(|r| json!({"when": text(&r.when), "value": text(&r.value)}));
                o.insert("other_resets".into(), others.collect());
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
                "signal": signal_name(design, d.signal, d.lsb, d.width),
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
                "signal": name(m.signal),
                "writes": m.writes.iter().map(|w| json!({
                    "clock": w.clock.as_ref().map(|c| text(&c.value)),
                    "edge": w.clock.as_ref().map(|c| edge_text(c.edge)),
                    "enables": w.enables.iter().map(text).collect::<Vec<_>>(),
                    "address": text(&w.address),
                    "lsb": w.lsb,
                    "width": w.width,
                    "data": text(&w.data),
                })).collect::<Vec<_>>(),
                "reads": m.reads.iter().map(|r| json!({
                    "address": text(&r.address),
                    "target": name(r.target),
                    "synchronous": r.synchronous,
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    let fsms: Vec<Json> = state_machines_of(design, df, &stored)
        .iter()
        .map(|m| {
            let state = |v: &LogicVec| m.state_name(design, v);
            let transitions: Vec<Json> = m
                .transitions
                .iter()
                .map(|t| {
                    json!({
                        "source": state(&t.source),
                        "target": state(&t.target),
                        "when": t.when.iter().map(text).collect::<Vec<_>>(),
                    })
                })
                .collect();
            json!({
                "signal": signal_name(design, m.signal, m.lsb, m.width),
                "states": m.states.iter().map(state).collect::<Vec<_>>(),
                "reset": m.reset.as_ref().map(state),
                "transitions": transitions,
            })
        })
        .collect();
    let doc = json!({
        "format": "verilox-dataflow",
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
    let mut nodes = BTreeSet::new();
    let mut edges = BTreeSet::new();
    let mut regs = BTreeSet::new();
    for d in &df.drivers {
        nodes.insert(d.signal);
        if matches!(d.kind, DriverKind::Register | DriverKind::Memory) {
            regs.insert(d.signal);
        }
        for s in d.value.signals() {
            nodes.insert(s);
            edges.insert((s, d.signal));
        }
    }
    let mut out = String::from("digraph dataflow {\n  rankdir=LR;\n");
    for n in &nodes {
        let shape = if regs.contains(n) { "box" } else { "ellipse" };
        out.push_str("  \"");
        write_signal(&mut out, design, *n, 0, u32::MAX);
        let _ = writeln!(out, "\" [shape={shape}];");
    }
    for (a, b) in &edges {
        out.push_str("  \"");
        write_signal(&mut out, design, *a, 0, u32::MAX);
        out.push_str("\" -> \"");
        write_signal(&mut out, design, *b, 0, u32::MAX);
        out.push_str("\";\n");
    }
    out.push_str("}\n");
    out
}
