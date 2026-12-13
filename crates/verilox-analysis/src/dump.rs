// SPDX-License-Identifier: Apache-2.0
use std::collections::BTreeSet;
use std::fmt::Write;

use verilox_elab::ir::{Edge, ProcessKind};
use verilox_elab::{Design, Direction, SignalId};
use verilox_span::Span;

use crate::dataflow::{Dataflow, Driver, DriverKind, Origin};
use crate::fsm::{fsm_text, state_machines};
use crate::node::{signal_name, Node};

fn edge_name(e: Edge) -> &'static str {
    match e {
        Edge::Pos => "posedge",
        Edge::Neg => "negedge",
        Edge::Both => "edge",
        Edge::Any => "change of",
    }
}

fn process_name(k: ProcessKind) -> &'static str {
    match k {
        ProcessKind::Continuous => "assign",
        ProcessKind::Always => "always",
        ProcessKind::AlwaysComb => "always_comb",
        ProcessKind::AlwaysFf => "always_ff",
        ProcessKind::AlwaysLatch => "always_latch",
        ProcessKind::Initial => "initial",
        ProcessKind::Final => "final",
    }
}

fn kind_name(k: DriverKind) -> &'static str {
    match k {
        DriverKind::Comb => "comb",
        DriverKind::Register => "register",
        DriverKind::Latch => "latch",
        DriverKind::Memory => "memory",
        DriverKind::Initial => "initial",
    }
}

struct Ctx<'a> {
    design: &'a Design,
    loc: &'a dyn Fn(Span) -> String,
}

impl Ctx<'_> {
    fn sig(&self, s: SignalId) -> String {
        signal_name(self.design, s, 0, u32::MAX)
    }

    fn node(&self, n: &Node) -> String {
        n.text(&|s, lsb, w| signal_name(self.design, s, lsb, w))
    }

    fn origin(&self, d: &Driver) -> String {
        match &d.origin {
            Origin::Process { kind, .. } => {
                format!("{} {}", process_name(*kind), (self.loc)(d.span))
            }
            Origin::PortIn { .. } | Origin::PortOut { .. } => {
                format!("connection {}", (self.loc)(d.span))
            }
            Origin::Cell { inst, port } => format!(
                "cell {}.{port} {}",
                self.design.instances[*inst].path,
                (self.loc)(d.span)
            ),
            Origin::MemoryWrite => String::new(),
            Origin::External => "input".to_string(),
        }
    }

    fn list(&self, set: &BTreeSet<SignalId>) -> String {
        if set.is_empty() {
            return "(none)".to_string();
        }
        set.iter()
            .map(|s| self.sig(*s))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// Readable dump of the dataflow: drivers and loads per signal, then
/// registers, latches, memories, constants, tristate drivers and the cones
/// of the top-level ports. `loc` renders a source location.
pub fn to_text(design: &Design, df: &Dataflow, loc: &dyn Fn(Span) -> String) -> String {
    let cx = Ctx { design, loc };
    let mut out = String::from("-- signals --\n");
    for id in design.preorder() {
        let inst = &design.instances[id];
        for index in 0..inst.signals.len() {
            let sig = SignalId { inst: id, index };
            let drivers: Vec<&Driver> = df.drivers_of(sig).collect();
            let readers: BTreeSet<SignalId> = df.readers_of(sig).map(|d| d.sig).collect();
            if drivers.is_empty() && readers.is_empty() && !df.is_event(sig) {
                continue;
            }
            let _ = writeln!(out, "{}", cx.sig(sig));
            for d in &drivers {
                let range = if d.lsb == 0 && d.width >= signal_width(design, sig) {
                    String::new()
                } else {
                    let n = signal_name(design, sig, d.lsb, d.width);
                    format!("{} ", &n[cx.sig(sig).len()..])
                };
                let mut parts = vec![kind_name(d.kind).to_string()];
                let origin = cx.origin(d);
                if !origin.is_empty() {
                    parts.push(origin);
                }
                if d.origin != Origin::External {
                    parts.push(format!("<- {}", cx.node(&d.value)));
                }
                let _ = writeln!(out, "  {range}{}", parts.join(" "));
            }
            let mut loads: Vec<String> = readers.iter().map(|s| cx.sig(*s)).collect();
            if df.is_event(sig) {
                loads.push("event control".to_string());
            }
            if !loads.is_empty() {
                let _ = writeln!(out, "  read by {}", loads.join(", "));
            }
        }
    }
    if !df.registers.is_empty() {
        out.push_str("-- registers --\n");
        for r in &df.registers {
            let d = &df.drivers[r.driver];
            let mut parts = Vec::new();
            if let Some((c, e)) = r.clock {
                parts.push(format!("clock {} {}", edge_name(e), cx.sig(c)));
            }
            if let Some(rs) = &r.async_reset {
                parts.push(format!(
                    "async reset when {} to {}",
                    cx.node(&rs.cond),
                    cx.node(&rs.value)
                ));
            }
            if let Some(rs) = &r.sync_reset {
                parts.push(format!(
                    "sync reset when {} to {}",
                    cx.node(&rs.cond),
                    cx.node(&rs.value)
                ));
            }
            if !r.enables.is_empty() {
                let en: Vec<String> = r.enables.iter().map(|e| cx.node(e)).collect();
                parts.push(format!("enable {}", en.join(" && ")));
            }
            parts.push(format!("next {}", cx.node(&r.next)));
            let _ = writeln!(
                out,
                "{}: {}",
                signal_name(design, d.sig, d.lsb, d.width),
                parts.join(", ")
            );
        }
    }
    if !df.latches.is_empty() {
        out.push_str("-- latches --\n");
        for l in &df.latches {
            let d = &df.drivers[l.driver];
            let note = if l.intended { "" } else { ", not intended" };
            let _ = writeln!(
                out,
                "{}: {}{note}",
                signal_name(design, d.sig, d.lsb, d.width),
                cx.node(&d.value)
            );
        }
    }
    if !df.memories.is_empty() {
        out.push_str("-- memories --\n");
        for m in &df.memories {
            let s = &design.instances[m.sig.inst].signals[m.sig.index];
            let depth: u32 = s.ty.unpacked_sizes().iter().product();
            let _ = writeln!(out, "{}: {depth} x {}", cx.sig(m.sig), s.ty.width());
            for w in &m.writes {
                let mut parts = Vec::new();
                if let Some((c, e)) = w.clock {
                    parts.push(format!("clock {} {}", edge_name(e), cx.sig(c)));
                }
                if !w.enables.is_empty() {
                    let en: Vec<String> = w.enables.iter().map(|e| cx.node(e)).collect();
                    parts.push(format!("enable {}", en.join(" && ")));
                }
                parts.push(format!("address {}", cx.node(&w.addr)));
                parts.push(format!("data {}", cx.node(&w.data)));
                let _ = writeln!(out, "  write: {}", parts.join(", "));
            }
            for r in &m.reads {
                let mode = if r.synchronous {
                    "synchronous"
                } else {
                    "asynchronous"
                };
                let _ = writeln!(
                    out,
                    "  read: address {} to {}, {mode}",
                    cx.node(&r.addr),
                    cx.sig(r.dest)
                );
            }
        }
    }
    let fsms = state_machines(design, df);
    if !fsms.is_empty() {
        out.push_str("-- state machines --\n");
        out.push_str(&fsm_text(design, &fsms));
    }
    let constants: Vec<&Driver> = df
        .drivers
        .iter()
        .filter(|d| d.kind == DriverKind::Comb && matches!(d.value, Node::Const(_)))
        .collect();
    if !constants.is_empty() {
        out.push_str("-- constants --\n");
        for d in constants {
            let _ = writeln!(
                out,
                "{} = {}",
                signal_name(design, d.sig, d.lsb, d.width),
                cx.node(&d.value)
            );
        }
    }
    let tristate: Vec<&Driver> = df.drivers.iter().filter(|d| d.value.has_z()).collect();
    if !tristate.is_empty() {
        out.push_str("-- tristate --\n");
        for d in tristate {
            let _ = writeln!(
                out,
                "{} <- {}",
                signal_name(design, d.sig, d.lsb, d.width),
                cx.node(&d.value)
            );
        }
    }
    let mut cones = String::new();
    for &top in &design.tops {
        let inst = &design.instances[top];
        for p in &inst.ports {
            let Some(index) = inst.signals.iter().position(|s| s.name == p.name) else {
                continue;
            };
            let sig = SignalId { inst: top, index };
            if p.direction == Direction::In {
                let sinks = df.fan_out(design, sig);
                let _ = writeln!(cones, "fan-out of {}: {}", cx.sig(sig), cx.list(&sinks));
            } else if p.direction != Direction::Interface {
                let (sources, cells) = df.fan_in(sig);
                let via = if cells.is_empty() {
                    String::new()
                } else {
                    let names: Vec<&str> = cells
                        .iter()
                        .map(|c| design.instances[*c].path.as_str())
                        .collect();
                    format!(" via {}", names.join(", "))
                };
                let _ = writeln!(
                    cones,
                    "fan-in of {}: {}{via}",
                    cx.sig(sig),
                    cx.list(&sources)
                );
            }
        }
    }
    if !cones.is_empty() {
        out.push_str("-- cones --\n");
        out.push_str(&cones);
    }
    out
}

fn signal_width(design: &Design, sig: SignalId) -> u32 {
    design.instances[sig.inst]
        .signals
        .get(sig.index)
        .map(|s| {
            s.ty.unpacked_sizes()
                .iter()
                .fold(s.ty.width(), |w, &n| w.saturating_mul(n))
        })
        .unwrap_or(1)
}
