// SPDX-License-Identifier: Apache-2.0
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use verilox_diag::{Code, Diagnostic};
use verilox_elab::ir::{Edge, ExprKind, ProcessKind};
use verilox_elab::{Design, Direction, InstanceId, InstanceKind, SignalId};
use verilox_span::Span;

use crate::clock::{Clock, Timing};
use crate::exec::{self, slice, Outcome};
use crate::index::{Lists, Numbers};
use crate::node::{signal_name, Node};

/// Where a driver comes from.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Origin {
    /// A process of an instance: its index in
    /// [`Instance::processes`](verilox_elab::Instance::processes).
    #[non_exhaustive]
    Process {
        /// Instance.
        instance: InstanceId,
        /// Process index.
        index: usize,
        /// Process kind.
        kind: ProcessKind,
    },
    /// An input port of `inst`, driven by its connection in the parent.
    #[non_exhaustive]
    PortIn {
        /// Child instance.
        instance: InstanceId,
        /// Port name.
        port: Arc<str>,
    },
    /// A signal of the parent driven by output `port` of `inst`.
    #[non_exhaustive]
    PortOut {
        /// Child instance.
        instance: InstanceId,
        /// Port name.
        port: Arc<str>,
    },
    /// A signal driven by output `port` of black-box cell `inst`.
    #[non_exhaustive]
    Cell {
        /// Cell instance.
        instance: InstanceId,
        /// Port name.
        port: Arc<str>,
    },
    /// Writes to a memory, from the processes in [`Dataflow::memories`].
    MemoryWrite,
    /// A top-level input, driven from outside the design.
    External,
}

/// What kind of logic a driver is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DriverKind {
    /// Combinational.
    Comb,
    /// Edge-triggered register.
    Register,
    /// Level-sensitive latch.
    Latch,
    /// Memory written through a run-time address.
    Memory,
    /// `initial` or `final` block.
    Initial,
}

impl DriverKind {
    /// Name used in dumps: `comb`, `register`, `latch`, `memory` or
    /// `initial`.
    pub fn as_str(self) -> &'static str {
        match self {
            DriverKind::Comb => "comb",
            DriverKind::Register => "register",
            DriverKind::Latch => "latch",
            DriverKind::Memory => "memory",
            DriverKind::Initial => "initial",
        }
    }
}

/// One driver of a bit range of a signal.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Driver {
    /// Driven signal.
    pub signal: SignalId,
    /// Lowest driven bit.
    pub lsb: u32,
    /// Number of driven bits.
    pub width: u32,
    /// Value in terms of signal values before the driver acts.
    pub value: Node,
    /// Source.
    pub origin: Origin,
    /// Kind of logic.
    pub kind: DriverKind,
    /// Source location.
    pub span: Span,
}

/// A reset of a register.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Reset {
    /// Condition under which the reset applies.
    pub when: Node,
    /// Value loaded.
    pub value: Node,
}

/// An inferred register.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Register {
    /// Index of its driver in [`Dataflow::drivers`].
    pub driver: usize,
    /// Clock, unless the process waits for several edges and does not test
    /// all but one.
    pub clock: Option<Clock>,
    /// Asynchronous reset: in the sensitivity list.
    pub async_reset: Option<Reset>,
    /// Synchronous reset.
    pub sync_reset: Option<Reset>,
    /// Conditions that must all hold for the register to load.
    pub enables: Vec<Node>,
    /// Value loaded when enabled.
    pub next: Node,
}

/// An inferred latch.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Latch {
    /// Index of its driver in [`Dataflow::drivers`].
    pub driver: usize,
    /// Declared with `always_latch`.
    pub intended: bool,
}

/// A write port of a memory.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct WritePort {
    /// Clock, unless the process waits for several edges and does not test
    /// all but one.
    pub clock: Option<Clock>,
    /// Conditions that must all hold to write.
    pub enables: Vec<Node>,
    /// Address.
    pub address: Node,
    /// Lowest bit of the word that is written.
    pub lsb: u32,
    /// Number of bits written.
    pub width: u32,
    /// Data.
    pub data: Node,
}

/// A read port of a memory.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct ReadPort {
    /// Address.
    pub address: Node,
    /// Signal that receives the data.
    pub target: SignalId,
    /// Read on a clock edge rather than combinationally.
    pub synchronous: bool,
}

/// An unpacked array written through run-time addresses.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Memory {
    /// The array.
    pub signal: SignalId,
    /// Write ports.
    pub writes: Vec<WritePort>,
    /// Read ports.
    pub reads: Vec<ReadPort>,
}

/// What the value of a signal depends on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct FanIn {
    /// Where the cone ends: signals without a driver in the design, and
    /// outputs of registers and memories.
    pub signals: BTreeSet<SignalId>,
    /// Black-box cells on the way.
    pub cells: BTreeSet<InstanceId>,
}

/// Dataflow of an elaborated design.
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
pub struct Dataflow {
    /// Every driver.
    pub drivers: Vec<Driver>,
    /// Registers.
    pub registers: Vec<Register>,
    /// Latches.
    pub latches: Vec<Latch>,
    /// Memories.
    pub memories: Vec<Memory>,
    /// Diagnostics: multiple drivers, latches, loops, undriven and unused
    /// signals.
    pub diagnostics: Vec<Diagnostic>,
    numbers: Numbers,
    /// Drivers of each signal and drivers that read it, by signal number.
    by_sig: Lists,
    readers: Lists,
    /// Processes each signal starts, and the drivers of those processes.
    events: HashMap<SignalId, BTreeSet<usize>>,
    by_process: Lists,
    /// Memories written on an edge of each signal.
    clocked: HashMap<SignalId, BTreeSet<SignalId>>,
    proc_reads: BTreeSet<SignalId>,
}

/// Port names that are outputs of a black-box cell (standard-cell
/// conventions).
fn is_cell_output(port: &str) -> bool {
    let p = port.to_ascii_uppercase();
    let base = p.trim_end_matches(|c: char| c.is_ascii_digit());
    matches!(
        base,
        "Y" | "Q"
            | "QN"
            | "Q_N"
            | "Z"
            | "ZN"
            | "X"
            | "O"
            | "OUT"
            | "CO"
            | "COUT"
            | "S"
            | "SUM"
            | "HI"
            | "LO"
            | "GCLK"
            | "ECK"
            | "QB"
    )
}

/// Bit ranges of signals an expression names, most significant first,
/// for driving through an output connection.
fn targets(e: &verilox_elab::ir::Expr, out: &mut Vec<(SignalId, u32, u32)>) {
    match &e.kind {
        ExprKind::Signal {
            signal: sig, lsb, ..
        } => out.push((*sig, *lsb, e.width)),
        ExprKind::Dynamic { signal: sig, .. } => out.push((*sig, 0, e.width)),
        ExprKind::Slice { base, .. } | ExprKind::Select { base, .. } => targets(base, out),
        ExprKind::Concat(v) => {
            for x in v {
                targets(x, out);
            }
        }
        _ => {}
    }
}

impl Dataflow {
    /// Drivers of a signal, in order.
    pub fn drivers_of(&self, sig: SignalId) -> impl Iterator<Item = &Driver> {
        self.listed(&self.by_sig, sig)
    }

    /// Drivers whose value reads `sig`.
    pub fn readers_of(&self, sig: SignalId) -> impl Iterator<Item = &Driver> {
        self.listed(&self.readers, sig)
    }

    fn listed<'a>(&'a self, lists: &'a Lists, sig: SignalId) -> impl Iterator<Item = &'a Driver> {
        self.numbers
            .get(sig)
            .into_iter()
            .flat_map(|n| lists.of(n))
            .filter_map(|&i| self.drivers.get(i))
    }

    /// Whether a sensitivity list watches `sig`.
    pub fn is_event(&self, sig: SignalId) -> bool {
        self.events.contains_key(&sig)
    }

    fn is_register(&self, sig: SignalId) -> bool {
        self.drivers_of(sig)
            .any(|d| matches!(d.kind, DriverKind::Register | DriverKind::Memory))
    }

    /// What the value of `sig` depends on through combinational logic.
    pub fn fan_in(&self, sig: SignalId) -> FanIn {
        let mut signals = BTreeSet::new();
        let mut cells = BTreeSet::new();
        let mut seen = BTreeSet::new();
        let mut stack: Vec<SignalId> = Vec::new();
        for d in self.drivers_of(sig) {
            if let Origin::Cell { instance: inst, .. } = d.origin {
                cells.insert(inst);
            }
            stack.extend(d.value.signals());
        }
        while let Some(s) = stack.pop() {
            if !seen.insert(s) {
                continue;
            }
            let ds: Vec<&Driver> = self
                .drivers_of(s)
                .filter(|d| d.kind != DriverKind::Initial)
                .collect();
            let external = ds.iter().all(|d| d.origin == Origin::External);
            if ds.is_empty() || external || self.is_register(s) {
                signals.insert(s);
                continue;
            }
            for d in ds {
                if let Origin::Cell { instance: inst, .. } = d.origin {
                    cells.insert(inst);
                }
                stack.extend(d.value.signals());
            }
        }
        FanIn { signals, cells }
    }

    /// Top-level outputs and registers that `sig` reaches through
    /// combinational logic.
    pub fn fan_out(&self, design: &Design, sig: SignalId) -> BTreeSet<SignalId> {
        let mut sinks = BTreeSet::new();
        let mut seen = BTreeSet::new();
        let mut stack = vec![sig];
        while let Some(s) = stack.pop() {
            if !seen.insert(s) {
                continue;
            }
            sinks.extend(self.clocked.get(&s).into_iter().flatten());
            for &p in self.events.get(&s).into_iter().flatten() {
                let started = self.by_process.of(p).iter();
                sinks.extend(started.filter_map(|&i| Some(self.drivers.get(i)?.signal)));
            }
            for d in self.readers_of(s) {
                let t = d.signal;
                if matches!(d.kind, DriverKind::Register | DriverKind::Memory) {
                    sinks.insert(t);
                    continue;
                }
                if is_output(design, t) {
                    sinks.insert(t);
                }
                stack.push(t);
            }
        }
        sinks
    }
}

/// Whether `sig` is a port of a top module other than an input.
fn is_output(design: &Design, sig: SignalId) -> bool {
    let id = sig.instance();
    if !design.tops.contains(&id) {
        return false;
    }
    let inst = &design[id];
    let name = inst.signals.get(sig.index()).map(|s| s.name.as_str());
    name.and_then(|n| inst.port(n))
        .is_some_and(|p| p.direction != Direction::In)
}

fn top_inputs(design: &Design) -> BTreeSet<SignalId> {
    let mut out = BTreeSet::new();
    for &top in &design.tops {
        let inst = &design[top];
        for p in &inst.ports {
            if p.direction != Direction::In {
                continue;
            }
            if let Some(index) = inst.signals.iter().position(|s| s.name == p.name) {
                out.insert(SignalId::new(top, index));
            }
        }
    }
    out
}

/// Every signal of the design, in the order of [`Numbers`].
fn signal_ids(design: &Design) -> Vec<SignalId> {
    design
        .instances()
        .flat_map(|(id, inst)| (0..inst.signals.len()).map(move |i| SignalId::new(id, i)))
        .collect()
}

pub(crate) fn total_width(design: &Design, sig: SignalId) -> u32 {
    design[sig.instance()]
        .signals
        .get(sig.index())
        .map(|s| {
            s.ty.unpacked_sizes()
                .iter()
                .fold(s.ty.width(), |w, &n| w.saturating_mul(n))
        })
        .unwrap_or(1)
}

fn is_edge_triggered(p: &verilox_elab::ir::Process) -> bool {
    p.events.iter().any(|e| e.edge != Edge::Any)
}

/// What the processes of one or more instances do.
#[derive(Default)]
struct Found {
    drivers: Vec<Driver>,
    mem_writes: BTreeMap<SignalId, Vec<WritePort>>,
    task_reads: BTreeSet<SignalId>,
    event_users: Vec<(SignalId, InstanceId, usize)>,
    timing: HashMap<(InstanceId, usize), Timing>,
    /// Loops whose iterations are not known.
    loops: BTreeSet<Span>,
    /// What the analysis leaves out, and where.
    unfollowed: BTreeSet<(Span, String)>,
    proc_reads: BTreeSet<SignalId>,
}

fn run_processes(design: &Design, id: InstanceId, found: &mut Found) {
    for (index, p) in design[id].processes.iter().enumerate() {
        let out: Outcome = exec::run(design, id, p);
        let edge = is_edge_triggered(p);
        for s in p.events.iter().flat_map(|e| e.expr.signals()) {
            found.event_users.push((s, id, index));
        }
        let timing = Timing::new(
            design,
            id,
            p,
            out.values.iter().map(|(_, seg)| &seg.node),
            out.mem_writes.iter().flat_map(|w| &w.conds),
        );
        found.proc_reads.extend(out.reads.iter().copied());
        if !matches!(p.kind, ProcessKind::Initial | ProcessKind::Final) {
            found.loops.extend(&out.loops);
            found.unfollowed.extend(out.unfollowed);
        }
        for (sig, seg) in out.values {
            let kind = match p.kind {
                ProcessKind::Initial | ProcessKind::Final => DriverKind::Initial,
                ProcessKind::AlwaysLatch => DriverKind::Latch,
                _ if edge => DriverKind::Register,
                _ if seg.node.holds() => DriverKind::Latch,
                _ => DriverKind::Comb,
            };
            found.drivers.push(Driver {
                signal: sig,
                lsb: seg.lsb,
                width: seg.width,
                value: seg.node,
                origin: Origin::Process {
                    instance: id,
                    index,
                    kind: p.kind,
                },
                kind,
                span: p.span,
            });
        }
        for w in out.mem_writes {
            found.mem_writes.entry(w.sig).or_default().push(WritePort {
                clock: timing.clock.clone(),
                enables: w.conds,
                address: w.addr,
                lsb: w.lsb,
                width: w.width,
                data: w.data,
            });
        }
        for a in out.task_args {
            found.task_reads.extend(a.signals());
        }
        if edge {
            found.timing.insert((id, index), timing);
        }
    }
}

fn memory_drivers<'a>(
    design: &'a Design,
    mem_writes: &'a BTreeMap<SignalId, Vec<WritePort>>,
) -> impl Iterator<Item = Driver> + 'a {
    mem_writes.iter().map(|(&signal, writes)| {
        let args = writes.iter().flat_map(|w| {
            let data = [w.address.clone(), w.data.clone()];
            data.into_iter().chain(w.enables.clone())
        });
        let inst = &design[signal.instance()];
        let declared = inst.signals.get(signal.index());
        Driver {
            signal,
            lsb: 0,
            width: total_width(design, signal),
            value: Node::Op {
                op: "write".into(),
                args: args.collect(),
            },
            origin: Origin::MemoryWrite,
            kind: DriverKind::Memory,
            span: declared.map_or(inst.span, |s| s.span),
        }
    })
}

/// Drivers from the continuous assignments and procedural blocks of one
/// instance, without what its ports and the instances inside it drive. Works
/// on a design that is not expanded, where modules have the processes.
pub fn process_drivers(design: &Design, instance: InstanceId) -> Vec<Driver> {
    let mut found = Found::default();
    run_processes(design, instance, &mut found);
    let mut drivers = std::mem::take(&mut found.drivers);
    drivers.extend(memory_drivers(design, &found.mem_writes));
    drivers
}

/// Builds the dataflow of `design`. One that is not expanded has no
/// connections between modules to follow: the result is empty except for an
/// error.
pub fn analyze(design: &Design) -> Dataflow {
    let mut df = Dataflow::default();
    if !design.expanded {
        df.diagnostics.extend(design.tops.first().map(|&top| {
            Diagnostic::new(
                Code::NotExpanded,
                design[top].span,
                "dataflow needs a design with expanded instances",
            )
        }));
        return df;
    }
    let order = design.preorder();
    let mut found = Found::default();
    for &id in &order {
        run_processes(design, id, &mut found);
        df.drivers.append(&mut found.drivers);
        let inst = &design[id];
        if inst.kind == InstanceKind::Blackbox {
            cell_drivers(design, &mut df, id);
            continue;
        }
        if inst.parent.is_some() {
            port_drivers(design, &mut df, id);
        }
    }
    df.drivers.extend(memory_drivers(design, &found.mem_writes));
    for &top in &design.tops {
        let inst = &design[top];
        for p in &inst.ports {
            if !matches!(p.direction, Direction::In | Direction::InOut) {
                continue;
            }
            let Some(index) = inst.signals.iter().position(|s| s.name == p.name) else {
                continue;
            };
            let sig = SignalId::new(top, index);
            df.drivers.push(Driver {
                signal: sig,
                lsb: 0,
                width: total_width(design, sig),
                value: Node::Unknown(Vec::new()),
                origin: Origin::External,
                kind: DriverKind::Comb,
                span: p.span,
            });
        }
    }
    df.drivers.shrink_to_fit();
    df.numbers = Numbers::new(design);
    let mut driven = Vec::with_capacity(df.drivers.len());
    let mut read = Vec::with_capacity(df.drivers.len());
    for (i, d) in df.drivers.iter().enumerate() {
        driven.extend(df.numbers.get(d.signal).map(|n| (n, i)));
        for s in d.value.signals() {
            read.extend(df.numbers.get(s).map(|n| (n, i)));
        }
    }
    df.by_sig = Lists::new(df.numbers.len(), &driven);
    df.readers = Lists::new(df.numbers.len(), &read);
    drop((driven, read));
    index_processes(&mut df, found.event_users);
    df.proc_reads = found.proc_reads;
    infer_registers(&mut df, &found.timing);
    infer_memories(&mut df, found.mem_writes);
    index_memories(&mut df);
    check(design, &mut df, &order, &found.task_reads);
    df.diagnostics.extend(found.loops.into_iter().map(|span| {
        Diagnostic::new(
            Code::LoopUnroll,
            span,
            "loop cannot be unrolled, the values it assigns are unknown",
        )
    }));
    df.diagnostics.extend(
        found
            .unfollowed
            .into_iter()
            .map(|(span, message)| Diagnostic::new(Code::Unfollowed, span, message)),
    );
    df
}

fn index_processes(df: &mut Dataflow, event_users: Vec<(SignalId, InstanceId, usize)>) {
    let mut numbers = HashMap::new();
    for (s, inst, index) in event_users {
        let next = numbers.len();
        let n = *numbers.entry((inst, index)).or_insert(next);
        df.events.entry(s).or_default().insert(n);
    }
    let process = |d: &Driver| match d.origin {
        Origin::Process {
            instance, index, ..
        } => numbers.get(&(instance, index)).copied(),
        _ => None,
    };
    let started: Vec<(usize, usize)> = df
        .drivers
        .iter()
        .enumerate()
        .filter_map(|(i, d)| Some((process(d)?, i)))
        .collect();
    df.by_process = Lists::new(numbers.len(), &started);
}

fn index_memories(df: &mut Dataflow) {
    for m in &df.memories {
        for clock in m.writes.iter().filter_map(|w| w.clock.as_ref()) {
            for s in clock.value.signals() {
                df.clocked.entry(s).or_default().insert(m.signal);
            }
        }
    }
}

fn port_drivers(design: &Design, df: &mut Dataflow, id: InstanceId) {
    let inst = &design[id];
    for c in &inst.connections {
        let Some(port) = inst.port(&c.port) else {
            continue;
        };
        let Some(index) = inst.signals.iter().position(|s| *s.name == *c.port) else {
            continue;
        };
        let child_sig = SignalId::new(id, index);
        let Some(expr) = &c.expr else { continue };
        match port.direction {
            Direction::In | Direction::InOut | Direction::Ref => df.drivers.push(Driver {
                signal: child_sig,
                lsb: 0,
                width: total_width(design, child_sig),
                value: match inst.parent {
                    Some(parent) => exec::value(design, parent, expr),
                    None => exec::pure(expr),
                },
                origin: Origin::PortIn {
                    instance: id,
                    port: c.port.clone(),
                },
                kind: DriverKind::Comb,
                span: c.span,
            }),
            Direction::Out => {
                let mut parts = Vec::new();
                targets(expr, &mut parts);
                let total: u32 = parts.iter().map(|p| p.2).fold(0, u32::saturating_add);
                let child_w = total_width(design, child_sig);
                let mut top = total;
                for (sig, lsb, width) in parts {
                    let lo = top.saturating_sub(width);
                    top = lo;
                    let value = slice(
                        Node::Signal {
                            signal: child_sig,
                            lsb: 0,
                            width: child_w,
                        },
                        lo,
                        width,
                        total.max(child_w),
                    );
                    df.drivers.push(Driver {
                        signal: sig,
                        lsb,
                        width,
                        value,
                        origin: Origin::PortOut {
                            instance: id,
                            port: c.port.clone(),
                        },
                        kind: DriverKind::Comb,
                        span: c.span,
                    });
                }
            }
            Direction::Interface => {}
        }
    }
}

fn cell_drivers(design: &Design, df: &mut Dataflow, id: InstanceId) {
    let inst = &design[id];
    let named = inst
        .connections
        .iter()
        .any(|c| c.port.parse::<usize>().is_err());
    let is_out = |port: &str| {
        if named {
            is_cell_output(port)
        } else {
            port == "0"
        }
    };
    let pins: Vec<String> = inst
        .connections
        .iter()
        .map(|c| c.port.to_ascii_uppercase())
        .collect();
    let has = |p: &str| pins.iter().any(|x| x == p);
    let sequential = pins.iter().any(|p| {
        matches!(
            p.as_str(),
            "CLK" | "CK" | "CLK_N" | "CLKN" | "CP" | "GATE" | "GATE_N" | "GN"
        )
    }) || (has("D") && (has("Q") || has("QN") || has("Q_N")));
    let inputs: Vec<Node> = inst
        .connections
        .iter()
        .filter(|c| !is_out(&c.port))
        .filter_map(|c| c.expr.as_ref().map(exec::pure))
        .collect();
    for c in inst.connections.iter().filter(|c| is_out(&c.port)) {
        let Some(expr) = &c.expr else { continue };
        let mut parts = Vec::new();
        targets(expr, &mut parts);
        for (sig, lsb, width) in parts {
            df.drivers.push(Driver {
                signal: sig,
                lsb,
                width,
                value: Node::Op {
                    op: inst.definition.clone(),
                    args: inputs.clone(),
                },
                origin: Origin::Cell {
                    instance: id,
                    port: c.port.clone(),
                },
                kind: if sequential {
                    DriverKind::Register
                } else {
                    DriverKind::Comb
                },
                span: c.span,
            });
        }
    }
}

fn is_const(n: &Node) -> bool {
    matches!(n, Node::Const(_))
}

fn infer_registers(df: &mut Dataflow, timing: &HashMap<(InstanceId, usize), Timing>) {
    for (i, d) in df.drivers.iter().enumerate() {
        if d.kind != DriverKind::Register {
            continue;
        }
        let Origin::Process {
            instance: inst,
            index,
            ..
        } = d.origin
        else {
            continue;
        };
        let Some(timing) = timing.get(&(inst, index)) else {
            continue;
        };
        let mut node = d.value.clone();
        let mut async_reset = None;
        if let Node::Mux {
            cond,
            then_value: then,
            else_value: els,
            ..
        } = &node
        {
            if timing.is_control(cond) && is_const(then) {
                async_reset = Some(Reset {
                    when: (**cond).clone(),
                    value: (**then).clone(),
                });
                node = (**els).clone();
            }
        }
        let mut sync_reset = None;
        if let Node::Mux {
            cond,
            then_value: then,
            else_value: els,
            ..
        } = &node
        {
            let cs = cond.signals();
            if is_const(then)
                && !matches!(**els, Node::Hold)
                && cs.len() == 1
                && cs[0] != d.signal
                && !timing.is_control(cond)
            {
                sync_reset = Some(Reset {
                    when: (**cond).clone(),
                    value: (**then).clone(),
                });
                node = (**els).clone();
            }
        }
        let mut enables = Vec::new();
        loop {
            match node {
                Node::Mux {
                    cond,
                    then_value: then,
                    else_value: els,
                    ..
                } if *els == Node::Hold => {
                    enables.push(*cond);
                    node = *then;
                }
                Node::Mux {
                    cond,
                    then_value: then,
                    else_value: els,
                    ..
                } if *then == Node::Hold => {
                    enables.push(Node::Op {
                        op: "!".into(),
                        args: vec![*cond],
                    });
                    node = *els;
                }
                other => {
                    node = other;
                    break;
                }
            }
        }
        df.registers.push(Register {
            driver: i,
            clock: timing.clock.clone(),
            async_reset,
            sync_reset,
            enables,
            next: node,
        });
    }
    for (i, d) in df.drivers.iter().enumerate() {
        if d.kind == DriverKind::Latch {
            let intended = matches!(
                d.origin,
                Origin::Process {
                    kind: ProcessKind::AlwaysLatch,
                    ..
                }
            );
            df.latches.push(Latch {
                driver: i,
                intended,
            });
        }
    }
}

fn infer_memories(df: &mut Dataflow, writes: BTreeMap<SignalId, Vec<WritePort>>) {
    let mut reads: HashMap<SignalId, Vec<ReadPort>> =
        writes.keys().map(|s| (*s, Vec::new())).collect();
    for d in &df.drivers {
        if d.kind == DriverKind::Memory {
            continue;
        }
        d.value.visit(&mut |n| {
            if let Node::Dynamic {
                signal: sig, index, ..
            } = n
            {
                if let Some(r) = reads.get_mut(sig) {
                    r.push(ReadPort {
                        address: (**index).clone(),
                        target: d.signal,
                        synchronous: d.kind == DriverKind::Register,
                    });
                }
            }
        });
    }
    for (sig, w) in writes {
        df.memories.push(Memory {
            signal: sig,
            writes: w,
            reads: reads.remove(&sig).unwrap_or_default(),
        });
    }
}

/// A driven bit range `lo..hi`, the process it comes from, and the driver.
struct DrivenRange {
    lo: u32,
    hi: u32,
    process: Option<(InstanceId, usize)>,
    driver: usize,
}

/// The later driver of two overlapping ranges from different processes,
/// latest over all such pairs found. Sweeps the ranges by low bit keeping
/// the furthest-reaching earlier range and the furthest-reaching one from
/// another process, so a wide bus driven bit by bit stays linear.
fn overlap(ranges: &mut [DrivenRange]) -> Option<usize> {
    let same = |x: &DrivenRange, y: &DrivenRange| x.process.is_some() && x.process == y.process;
    ranges.sort_by_key(|r| r.lo);
    let mut first: Option<&DrivenRange> = None;
    let mut second: Option<&DrivenRange> = None;
    let mut hit: Option<usize> = None;
    for r in ranges.iter() {
        let other = match first {
            Some(f) if !same(f, r) => Some(f),
            _ => second,
        };
        if let Some(p) = other.filter(|p| p.hi > r.lo) {
            let later = p.driver.max(r.driver);
            hit = Some(hit.map_or(later, |h| h.max(later)));
        }
        match first {
            Some(f) if r.hi <= f.hi => {
                if !same(f, r) && second.is_none_or(|s| r.hi > s.hi) {
                    second = Some(r);
                }
            }
            Some(f) if same(f, r) => first = Some(r),
            _ => {
                second = first;
                first = Some(r);
            }
        }
    }
    hit
}

fn check(
    design: &Design,
    df: &mut Dataflow,
    order: &[InstanceId],
    task_reads: &BTreeSet<SignalId>,
) {
    let name = |s: SignalId| signal_name(design, s, 0, u32::MAX);
    let mut diags = Vec::new();
    let mut ranges: Vec<DrivenRange> = Vec::new();
    for (n, sig) in signal_ids(design).into_iter().enumerate() {
        ranges.clear();
        for &i in df.by_sig.of(n) {
            let d = &df.drivers[i];
            if matches!(d.kind, DriverKind::Initial | DriverKind::Memory) || d.value.has_z() {
                continue;
            }
            let process = match d.origin {
                Origin::Process {
                    instance: inst,
                    index,
                    ..
                } => Some((inst, index)),
                _ => None,
            };
            ranges.push(DrivenRange {
                lo: d.lsb,
                hi: d.lsb.saturating_add(d.width),
                process,
                driver: i,
            });
        }
        if let Some(i) = overlap(&mut ranges) {
            diags.push(Diagnostic::new(
                Code::MultiDriver,
                df.drivers[i].span,
                format!("'{}' has more than one driver", name(sig)),
            ));
        }
    }
    for l in &df.latches {
        if l.intended {
            continue;
        }
        let d = &df.drivers[l.driver];
        diags.push(Diagnostic::new(
            Code::LatchInferred,
            d.span,
            format!("latch inferred for '{}'", name(d.signal)),
        ));
    }
    let tops_in = top_inputs(design);
    for &id in order {
        let inst = &design[id];
        if inst.kind == InstanceKind::Blackbox {
            continue;
        }
        for (index, s) in inst.signals.iter().enumerate() {
            let sig = SignalId::new(id, index);
            let driven = df.drivers_of(sig).next().is_some();
            let read = df.readers_of(sig).next().is_some()
                || df.events.contains_key(&sig)
                || df.proc_reads.contains(&sig)
                || task_reads.contains(&sig);
            let is_port = inst.port(&s.name).is_some();
            if read && !driven && !tops_in.contains(&sig) {
                diags.push(Diagnostic::new(
                    Code::Undriven,
                    s.span,
                    format!("'{}' is read but never driven", name(sig)),
                ));
            }
            if driven && !read && !is_port {
                diags.push(Diagnostic::new(
                    Code::Unused,
                    s.span,
                    format!("'{}' is driven but never read", name(sig)),
                ));
            }
        }
    }
    for scc in comb_loops(design, df) {
        if !bit_loop(design, df, &scc) {
            continue;
        }
        let names: Vec<String> = scc.iter().map(|s| format!("'{}'", name(*s))).collect();
        let span = scc
            .first()
            .and_then(|s| df.drivers_of(*s).next())
            .map(|d| d.span);
        if let Some(span) = span {
            diags.push(Diagnostic::new(
                Code::CombLoop,
                span,
                format!("combinational loop through {}", names.join(", ")),
            ));
        }
    }
    df.diagnostics = diags;
}

/// Whether a signal-level loop is also a loop between bits: assignments
/// between different bits of one vector are not.
fn bit_loop(design: &Design, df: &Dataflow, scc: &[SignalId]) -> bool {
    const LIMIT: usize = 1 << 16;
    let mut base: HashMap<SignalId, (usize, u32)> = HashMap::new();
    let mut n = 0usize;
    for s in scc {
        let w = total_width(design, *s).max(1);
        base.insert(*s, (n, w));
        n = n.saturating_add(w as usize);
    }
    if n > LIMIT {
        return true;
    }
    let mut succ: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut edges = 0usize;
    for s in scc {
        let (to, tw) = base[s];
        for d in df.drivers_of(*s) {
            if d.kind != DriverKind::Comb || d.origin == Origin::External {
                continue;
            }
            let mut reads = Vec::new();
            d.value.visit(&mut |n| match n {
                Node::Signal {
                    signal: sig,
                    lsb,
                    width,
                } if base.contains_key(sig) => reads.push((*sig, *lsb, *width)),
                Node::Dynamic { signal: sig, .. } if base.contains_key(sig) => {
                    reads.push((*sig, 0, u32::MAX))
                }
                _ => {}
            });
            for (rs, rl, rw) in reads {
                let (from, fw) = base[&rs];
                for rb in rl..rl.saturating_add(rw).min(fw) {
                    for db in d.lsb..d.lsb.saturating_add(d.width).min(tw) {
                        succ[from + rb as usize].push(to + db as usize);
                        edges += 1;
                        if edges > LIMIT * 16 {
                            return true;
                        }
                    }
                }
            }
        }
    }
    let mut color = vec![0u8; n];
    for start in 0..n {
        if color[start] != 0 {
            continue;
        }
        let mut stack = vec![(start, 0usize)];
        color[start] = 1;
        while let Some((v, i)) = stack.pop() {
            if let Some(&w) = succ[v].get(i) {
                stack.push((v, i + 1));
                match color[w] {
                    0 => {
                        color[w] = 1;
                        stack.push((w, 0));
                    }
                    1 => return true,
                    _ => {}
                }
            } else {
                color[v] = 2;
            }
        }
    }
    false
}

/// Strongly connected components of the combinational dependency graph
/// that form loops (Tarjan's algorithm, iterative).
fn comb_loops(design: &Design, df: &Dataflow) -> Vec<Vec<SignalId>> {
    let sigs = signal_ids(design);
    let comb = |s: usize| {
        df.readers.of(s).iter().filter_map(|&i| {
            let d = &df.drivers[i];
            let comb = d.kind == DriverKind::Comb && d.origin != Origin::External;
            df.numbers.get(d.signal).filter(|_| comb)
        })
    };
    let successors = |s: usize| {
        let mut out: Vec<usize> = comb(s).collect();
        out.sort_unstable();
        out.dedup();
        out
    };
    let mut index: Vec<Option<usize>> = vec![None; sigs.len()];
    let mut low = vec![0; sigs.len()];
    let mut on_stack = vec![false; sigs.len()];
    let mut stack: Vec<usize> = Vec::new();
    let mut work: Vec<(usize, Vec<usize>)> = Vec::new();
    let mut next = 0;
    let mut out = Vec::new();
    for root in 0..sigs.len() {
        if index[root].is_some() {
            continue;
        }
        let mut enter = Some(root);
        loop {
            if let Some(v) = enter.take() {
                index[v] = Some(next);
                low[v] = next;
                next += 1;
                stack.push(v);
                on_stack[v] = true;
                work.push((v, successors(v)));
            }
            let Some((v, rest)) = work.last_mut() else {
                break;
            };
            let v = *v;
            if let Some(w) = rest.pop() {
                match index[w] {
                    None => enter = Some(w),
                    Some(i) if on_stack[w] => low[v] = low[v].min(i),
                    Some(_) => {}
                }
                continue;
            }
            work.pop();
            if let Some((parent, _)) = work.last() {
                low[*parent] = low[*parent].min(low[v]);
            }
            if index[v] == Some(low[v]) {
                let mut comp = Vec::new();
                while let Some(w) = stack.pop() {
                    on_stack[w] = false;
                    comp.push(sigs[w]);
                    if w == v {
                        break;
                    }
                }
                if comp.len() > 1 || comb(v).any(|w| w == v) {
                    comp.sort();
                    out.push(comp);
                }
            }
        }
    }
    out
}
