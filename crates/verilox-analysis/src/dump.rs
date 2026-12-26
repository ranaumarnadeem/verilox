// SPDX-License-Identifier: Apache-2.0
use std::fmt::Write;

use verilox_elab::ir::Edge;
use verilox_elab::{Design, Direction, SignalId};
use verilox_span::Span;

use crate::clock::Clock;
use crate::dataflow::{Dataflow, Driver, DriverKind, Origin, Reset};
use crate::fsm::{fsm_text, state_machines_of};
use crate::node::{total_width, write_node, write_signal, Node, NodeRef};
use crate::select::write_select;
use crate::stored::{net_names, Stored};

fn edge_name(e: Edge) -> &'static str {
    match e {
        Edge::Pos => "posedge",
        Edge::Neg => "negedge",
        Edge::Both => "edge",
        Edge::Any => "change of",
    }
}

/// How much text to gather before handing it on.
const CHUNK: usize = 1 << 16;

struct Dump<'a> {
    design: &'a Design,
    loc: &'a dyn Fn(Span) -> String,
    out: String,
    sink: &'a mut dyn FnMut(&str),
}

impl Dump<'_> {
    fn text(&mut self, s: &str) {
        self.out.push_str(s);
    }

    fn sig(&mut self, s: SignalId) {
        write_signal(&mut self.out, self.design, s, 0, u32::MAX);
    }

    /// The bits a driver drives.
    fn target(&mut self, d: &Driver) {
        write_signal(&mut self.out, self.design, d.signal, d.lsb, d.width);
    }

    fn node(&mut self, n: &Node) {
        write_node(&mut self.out, self.design, n);
    }

    fn end_line(&mut self) {
        self.out.push('\n');
        self.pass_on();
    }

    fn pass_on(&mut self) {
        if self.out.len() >= CHUNK {
            (self.sink)(&self.out);
            self.out.clear();
        }
    }

    fn clock(&mut self, c: &Clock) {
        self.text("clock ");
        self.text(edge_name(c.edge));
        self.text(" ");
        self.node(&c.value);
    }

    fn reset(&mut self, kind: &str, r: &Reset) {
        self.text(kind);
        self.text(" reset when ");
        self.node(&r.when);
        self.text(" to ");
        self.node(&r.value);
    }

    fn enables(&mut self, enables: &[NodeRef]) {
        self.text("enable ");
        for (i, e) in enables.iter().enumerate() {
            if i > 0 {
                self.text(" && ");
            }
            self.node(e);
        }
    }

    fn origin(&mut self, d: &Driver) {
        match &d.origin {
            Origin::Process { kind, .. } => {
                self.text(" ");
                self.text(kind.as_str());
            }
            Origin::PortIn { .. } | Origin::PortOut { .. } => self.text(" connection"),
            Origin::Cell { instance, port } => {
                self.text(" cell ");
                self.text(&self.design[*instance].path);
                self.text(".");
                self.text(port);
            }
            Origin::MemoryWrite => return,
            Origin::External => return self.text(" input"),
        }
        self.text(" ");
        self.text(&(self.loc)(d.span));
    }

    fn list<'s>(&mut self, signals: impl IntoIterator<Item = &'s SignalId>) {
        let mut empty = true;
        for s in signals {
            if !empty {
                self.text(", ");
            }
            empty = false;
            self.sig(*s);
            self.pass_on();
        }
        if empty {
            self.text("(none)");
        }
    }

    fn signals(&mut self, df: &Dataflow) {
        self.text("-- signals --\n");
        let mut readers: Vec<SignalId> = Vec::new();
        for id in self.design.preorder() {
            for (index, s) in self.design[id].signals.iter().enumerate() {
                let sig = SignalId::new(id, index);
                readers.clear();
                readers.extend(df.readers_of(sig).map(|d| d.signal));
                readers.sort_unstable();
                readers.dedup();
                let event = df.is_event(sig);
                if readers.is_empty() && !event && df.drivers_of(sig).next().is_none() {
                    continue;
                }
                self.sig(sig);
                self.end_line();
                let total = total_width(&s.ty);
                for d in df.drivers_of(sig) {
                    self.text("  ");
                    if d.lsb != 0 || d.width < total {
                        write_select(&mut self.out, &s.ty, d.lsb, d.width);
                        self.text(" ");
                    }
                    self.text(d.kind.as_str());
                    self.origin(d);
                    if d.origin != Origin::External {
                        self.text(" <- ");
                        self.node(&d.value);
                    }
                    self.end_line();
                }
                if readers.is_empty() && !event {
                    continue;
                }
                self.text("  read by ");
                if !readers.is_empty() {
                    self.list(&readers);
                }
                if event {
                    self.text(if readers.is_empty() { "" } else { ", " });
                    self.text("event control");
                }
                self.end_line();
            }
        }
    }

    fn registers(&mut self, df: &Dataflow, stored: &[Option<Stored>]) {
        if !df.registers.is_empty() {
            self.text("-- registers --\n");
        }
        for (r, stored) in df.registers.iter().zip(stored) {
            let nets = net_names(self.design, stored);
            self.target(&df.drivers[r.driver]);
            if !nets.is_empty() {
                self.text(" as ");
                self.text(&nets.join(", "));
            }
            self.text(": ");
            if let Some(c) = &r.clock {
                self.clock(c);
                self.text(", ");
            }
            for rs in r.async_resets() {
                self.reset("async", rs);
                self.text(", ");
            }
            if let Some(rs) = &r.sync_reset {
                self.reset("sync", rs);
                self.text(", ");
            }
            if !r.enables.is_empty() {
                self.enables(&r.enables);
                self.text(", ");
            }
            self.text("next ");
            self.node(&r.next);
            self.end_line();
        }
    }

    fn latches(&mut self, df: &Dataflow) {
        if !df.latches.is_empty() {
            self.text("-- latches --\n");
        }
        for l in &df.latches {
            let d = &df.drivers[l.driver];
            self.target(d);
            self.text(": ");
            self.node(&d.value);
            self.text(if l.intended { "" } else { ", not intended" });
            self.end_line();
        }
    }

    fn memories(&mut self, df: &Dataflow) {
        if !df.memories.is_empty() {
            self.text("-- memories --\n");
        }
        for m in &df.memories {
            let s = &self.design[m.signal.instance()].signals[m.signal.index()];
            let depth: u32 = s.ty.unpacked_sizes().iter().product();
            self.sig(m.signal);
            let _ = write!(self.out, ": {depth} x {}", s.ty.width());
            self.end_line();
            for w in &m.writes {
                self.text("  write: ");
                if let Some(c) = &w.clock {
                    self.clock(c);
                    self.text(", ");
                }
                if !w.enables.is_empty() {
                    self.enables(&w.enables);
                    self.text(", ");
                }
                self.text("address ");
                self.node(&w.address);
                self.text(", data ");
                self.node(&w.data);
                self.end_line();
            }
            for r in &m.reads {
                self.text("  read: address ");
                self.node(&r.address);
                self.text(" to ");
                self.sig(r.target);
                self.text(if r.synchronous {
                    ", synchronous"
                } else {
                    ", asynchronous"
                });
                self.end_line();
            }
        }
    }

    fn values<'d>(&mut self, title: &str, arrow: &str, drivers: impl Iterator<Item = &'d Driver>) {
        for (i, d) in drivers.enumerate() {
            if i == 0 {
                self.text(title);
            }
            self.target(d);
            self.text(arrow);
            self.node(&d.value);
            self.end_line();
        }
    }

    fn cones(&mut self, df: &Dataflow) {
        let design = self.design;
        let mut title = "-- cones --\n";
        for &top in &design.tops {
            let inst = &design[top];
            for p in &inst.ports {
                let Some(index) = inst.signals.iter().position(|s| s.name == p.name) else {
                    continue;
                };
                if p.direction == Direction::Interface {
                    continue;
                }
                self.text(std::mem::take(&mut title));
                let sig = SignalId::new(top, index);
                if p.direction == Direction::In {
                    self.text("fan-out of ");
                    self.sig(sig);
                    self.text(": ");
                    self.list(&df.fan_out(design, sig));
                } else {
                    let fan_in = df.fan_in(sig);
                    self.text("fan-in of ");
                    self.sig(sig);
                    self.text(": ");
                    self.list(&fan_in.signals);
                    for (i, c) in fan_in.cells.iter().enumerate() {
                        self.text(if i == 0 { " via " } else { ", " });
                        self.text(&design[*c].path);
                        self.pass_on();
                    }
                }
                self.end_line();
            }
        }
    }
}

/// Readable dump of the dataflow: drivers and loads per signal, then
/// registers, latches, memories, constants, tristate drivers and the cones
/// of the top-level ports. `loc` renders a source location.
pub fn to_text(design: &Design, df: &Dataflow, loc: &dyn Fn(Span) -> String) -> String {
    let mut all = String::new();
    write_text(design, df, loc, &mut |s| all.push_str(s));
    all
}

/// Hands the text of [`to_text`] to `sink` in pieces.
pub fn write_text(
    design: &Design,
    df: &Dataflow,
    loc: &dyn Fn(Span) -> String,
    sink: &mut dyn FnMut(&str),
) {
    let mut o = Dump {
        design,
        loc,
        out: String::new(),
        sink,
    };
    o.signals(df);
    let stored = df.all_stored();
    o.registers(df, &stored);
    o.latches(df);
    o.memories(df);
    let fsms = state_machines_of(design, df, &stored);
    if !fsms.is_empty() {
        o.text("-- state machines --\n");
        o.text(&fsm_text(design, &fsms));
    }
    let constant = |d: &&Driver| d.kind == DriverKind::Comb && matches!(*d.value, Node::Const(_));
    o.values(
        "-- constants --\n",
        " = ",
        df.drivers.iter().filter(constant),
    );
    let tristate = |d: &&Driver| d.value.has_z();
    o.values(
        "-- tristate --\n",
        " <- ",
        df.drivers.iter().filter(tristate),
    );
    o.cones(df);
    (o.sink)(&o.out);
}
