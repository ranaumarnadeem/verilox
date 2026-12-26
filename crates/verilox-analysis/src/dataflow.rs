// SPDX-License-Identifier: Apache-2.0
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, OnceLock};

use verilox_diag::{Code, Diagnostic};
use verilox_elab::ir::{Edge, ExprKind, ProcessKind};
use verilox_elab::{Design, Direction, InstanceId, InstanceKind, SignalId};
use verilox_span::internal::on_large_stack;
use verilox_span::Span;

use crate::clock::{Clock, Timing};
use crate::cone::{affected, sources};
use crate::exec::{self, slice, Outcome};
use crate::index::{Lists, Numbers};
use crate::lint::{Clocked, Lint};
use crate::node::{signal_name, BySignal, Node, NodeRef};
use crate::ranges::Ranges;
use crate::select::SignalBits;
use crate::stored::Wires;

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
    pub value: NodeRef,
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
    pub when: NodeRef,
    /// Value loaded.
    pub value: NodeRef,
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
    /// Further asynchronous resets, such as a set: each applies when the
    /// ones before it do not.
    pub other_resets: Vec<Reset>,
    /// Synchronous reset.
    pub sync_reset: Option<Reset>,
    /// Conditions that must all hold for the register to load.
    pub enables: Vec<NodeRef>,
    /// Value loaded when enabled.
    pub next: NodeRef,
}

impl Register {
    pub(crate) fn async_resets(&self) -> impl Iterator<Item = &Reset> {
        self.async_reset.iter().chain(&self.other_resets)
    }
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
    pub enables: Vec<NodeRef>,
    /// Address.
    pub address: NodeRef,
    /// Lowest bit of the word that is written.
    pub lsb: u32,
    /// Number of bits written.
    pub width: u32,
    /// Data.
    pub data: NodeRef,
}

/// A read port of a memory.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct ReadPort {
    /// Address.
    pub address: NodeRef,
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

/// A process that waits for bits `low..end` of a signal.
#[derive(Clone, Debug)]
struct Trigger {
    low: u32,
    end: u32,
    edge: bool,
    process: usize,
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
    pub(crate) numbers: Numbers,
    /// Drivers of each signal and drivers that read it, by signal number.
    by_sig: Lists,
    pub(crate) readers: Lists,
    /// Processes that wait for each signal, and the registers and memories
    /// that each process loads.
    events: BySignal<Vec<Trigger>>,
    by_process: Lists,
    proc_reads: BTreeSet<SignalId>,
    /// Whether some value nests too deeply to recurse on any thread.
    deep: bool,
    pub(crate) wires: OnceLock<Wires>,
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
    /// Runs `f`, which recurses into the values, with enough stack for them.
    pub(crate) fn roomy<T: Send>(&self, f: impl Fn() -> T + Sync) -> T {
        if self.deep {
            on_large_stack(f)
        } else {
            f()
        }
    }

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

    /// Drivers of a signal, as indexes.
    pub(crate) fn indexes_of(&self, sig: SignalId) -> &[usize] {
        self.numbers.get(sig).map_or(&[], |n| self.by_sig.of(n))
    }

    /// Drivers whose value reads `sig`, as indexes.
    pub(crate) fn reader_indexes(&self, sig: SignalId) -> &[usize] {
        self.numbers.get(sig).map_or(&[], |n| self.readers.of(n))
    }

    /// Drivers that an edge of some of the bits of `sig` triggers.
    pub(crate) fn triggered(&self, sig: SignalId, bits: &Ranges) -> BTreeSet<usize> {
        let events = self.events.get(&sig).into_iter().flatten();
        events
            .filter(|e| e.edge && bits.within(e.low, e.end).next().is_some())
            .flat_map(|e| self.by_process.of(e.process))
            .copied()
            .collect()
    }
}

/// Whether `sig` is a port of a top module other than an input.
pub(crate) fn is_output(design: &Design, sig: SignalId) -> bool {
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

/// A process: its instance and its position there.
type ProcessId = (InstanceId, usize);

/// What the processes of one or more instances do.
#[derive(Default)]
struct Found {
    drivers: Vec<Driver>,
    mem_writes: BTreeMap<SignalId, Vec<WritePort>>,
    task_reads: BTreeSet<SignalId>,
    /// Bits that processes wait for.
    events: Vec<(SignalBits, bool, ProcessId)>,
    /// Memories that processes write.
    writers: Vec<(SignalId, ProcessId)>,
    timing: HashMap<(InstanceId, usize), Timing>,
    /// Loops whose iterations are not known.
    loops: BTreeSet<Span>,
    /// What the analysis leaves out, and where.
    unfollowed: BTreeSet<(Span, String)>,
    proc_reads: BTreeSet<SignalId>,
    lint: Lint,
}

fn run_processes(design: &Design, id: InstanceId, found: &mut Found) {
    let mut clocked = Vec::new();
    for (index, p) in design[id].processes.iter().enumerate() {
        let out: Outcome = exec::run(design, id, p);
        let edge = is_edge_triggered(p);
        let first_event = found.events.len();
        for e in &p.events {
            let edge = e.edge != Edge::Any;
            let mut named = e.expr.signals();
            exec::value(design, id, &e.expr).visit(&mut |n| {
                let bits = match n {
                    Node::Signal { signal, lsb, width } => SignalBits::new(*signal, *lsb, *width),
                    Node::Dynamic { signal, .. } => SignalBits::all(*signal),
                    _ => return,
                };
                named.retain(|s| *s != bits.signal);
                found.events.push((bits, edge, (id, index)));
            });
            let rest = named.into_iter().map(SignalBits::all);
            found
                .events
                .extend(rest.map(|bits| (bits, edge, (id, index))));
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
            found.lint.case_items(&p.body);
        }
        let listed: Vec<SignalBits> = found.events[first_event..].iter().map(|e| e.0).collect();
        let assigned = out.values.iter();
        let assigned = assigned.map(|(s, seg)| SignalBits::new(*s, seg.lsb, seg.width));
        let assigned: Vec<SignalBits> = assigned.collect();
        let written = out.mem_writes.iter().flat_map(|w| {
            let data = [&w.addr, &w.data];
            data.into_iter().chain(&w.conds)
        });
        let values = out.values.iter().map(|(_, seg)| &seg.node);
        let values = values.chain(written);
        let lint = &mut found.lint;
        if let Some(clock) = timing.clock.clone().filter(|_| edge) {
            clocked.push(Clocked::new(clock, &p.body, &assigned, values.clone()));
        }
        lint.sensitivity(design, p, &listed, &assigned, values);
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
            found.writers.push((w.sig, (id, index)));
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
    found.lint.races(design, &clocked);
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
            value: NodeRef::from(Node::Op {
                op: "write".into(),
                args: args.collect(),
                width: total_width(design, signal),
                signed: false,
            }),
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
    on_large_stack(|| build(design))
}

fn build(design: &Design) -> Dataflow {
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
                value: Node::Unknown(Vec::new()).into(),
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
    let mut signals = Vec::new();
    for (i, d) in df.drivers.iter().enumerate() {
        driven.extend(df.numbers.get(d.signal).map(|n| (n, i)));
        d.value.add_signals(&mut signals);
        df.deep = df.deep || d.value.is_deep();
        let numbers = signals.drain(..).filter_map(|s| df.numbers.get(s));
        read.extend(numbers.map(|n| (n, i)));
    }
    df.by_sig = Lists::new(df.numbers.len(), &driven);
    df.readers = Lists::new(df.numbers.len(), &read);
    drop((driven, read));
    index_processes(&mut df, &found.events, &found.writers);
    df.proc_reads = found.proc_reads;
    infer_registers(&mut df, &found.timing);
    infer_memories(&mut df, found.mem_writes);
    check(design, &mut df, &order, &found.task_reads);
    let changes = |b: SignalBits| df.drivers_in(b.signal, b.lsb, b.end()).next().is_some();
    let lint: Vec<Diagnostic> = found.lint.finish(design, changes).collect();
    df.diagnostics.extend(lint);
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

fn index_processes(
    df: &mut Dataflow,
    events: &[(SignalBits, bool, ProcessId)],
    writers: &[(SignalId, ProcessId)],
) {
    let mut numbers: HashMap<ProcessId, usize> = HashMap::new();
    for (bits, edge, process) in events {
        let next = numbers.len();
        let process = *numbers.entry(*process).or_insert(next);
        df.events.entry(bits.signal).or_default().push(Trigger {
            low: bits.lsb,
            end: bits.end(),
            edge: *edge,
            process,
        });
    }
    let mut writes: HashMap<SignalId, BTreeSet<usize>> = HashMap::new();
    for (memory, process) in writers {
        let process = numbers.get(process);
        writes.entry(*memory).or_default().extend(process);
    }
    let mut loads: Vec<(usize, usize)> = Vec::new();
    for (i, d) in df.drivers.iter().enumerate() {
        match d.origin {
            Origin::Process {
                instance, index, ..
            } => loads.extend(numbers.get(&(instance, index)).map(|p| (*p, i))),
            Origin::MemoryWrite => {
                loads.extend(writes.get(&d.signal).into_iter().flatten().map(|p| (*p, i)));
            }
            _ => {}
        }
    }
    df.by_process = Lists::new(numbers.len(), &loads);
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
                value: exec::port_value(design, inst.parent, expr, total_width(design, child_sig)),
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
                let signed = inst.signals.get(index).is_some_and(|s| s.ty.signed);
                let port = exec::signal_value(child_sig, child_w, total, signed);
                let mut top = total;
                for (sig, lsb, width) in parts {
                    let lo = top.saturating_sub(width);
                    top = lo;
                    let value = slice(port.clone(), lo, width, total.max(child_w));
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
    let inputs: Vec<NodeRef> = inst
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
                value: NodeRef::from(Node::Op {
                    op: inst.definition.to_string().into(),
                    args: inputs.clone(),
                    width,
                    signed: false,
                }),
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
        let mut node = &d.value;
        let mut async_resets = Vec::new();
        while let Node::Mux {
            cond,
            then_value: then,
            else_value: els,
            ..
        } = &**node
        {
            let (when, value, rest) = match (is_const(then), is_const(els)) {
                _ if !timing.is_control(cond) => break,
                (true, _) => (cond.clone(), then, els),
                (_, true) => (Node::logic("!", vec![cond.clone()]).into(), els, then),
                _ => break,
            };
            async_resets.push(Reset {
                when,
                value: value.clone(),
            });
            node = rest;
        }
        let mut async_resets = async_resets.into_iter();
        let mut sync_reset = None;
        if let Node::Mux {
            cond,
            then_value: then,
            else_value: els,
            ..
        } = &**node
        {
            let cs = cond.signals();
            if is_const(then)
                && !matches!(**els, Node::Hold)
                && cs.len() == 1
                && cs[0] != d.signal
                && !timing.is_control(cond)
            {
                sync_reset = Some(Reset {
                    when: cond.clone(),
                    value: then.clone(),
                });
                node = els;
            }
        }
        let mut enables = Vec::new();
        while let Node::Mux {
            cond,
            then_value: then,
            else_value: els,
            ..
        } = &**node
        {
            if matches!(**els, Node::Hold) {
                enables.push(cond.clone());
                node = then;
            } else if matches!(**then, Node::Hold) {
                enables.push(Node::logic("!", vec![cond.clone()]).into());
                node = els;
            } else {
                break;
            }
        }
        df.registers.push(Register {
            driver: i,
            clock: timing.clock.clone(),
            async_reset: async_resets.next(),
            other_resets: async_resets.collect(),
            sync_reset,
            enables,
            next: node.clone(),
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
                        address: index.clone(),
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
    let mut latched: Vec<(SignalId, Span, Ranges)> = Vec::new();
    for l in df.latches.iter().filter(|l| !l.intended) {
        let d = &df.drivers[l.driver];
        let same = |g: &&mut (SignalId, Span, Ranges)| (g.0, g.1) == (d.signal, d.span);
        let end = d.lsb.saturating_add(d.width);
        match latched.last_mut().filter(same) {
            Some(g) => g.2.add(d.lsb, end),
            None => {
                let mut bits = Ranges::default();
                bits.add(d.lsb, end);
                latched.push((d.signal, d.span, bits));
            }
        }
    }
    for (signal, span, bits) in &latched {
        for (low, end) in bits.iter() {
            let bits = signal_name(design, *signal, low, end - low);
            let message = format!("latch inferred for '{bits}'");
            diags.push(Diagnostic::new(Code::LatchInferred, *span, message));
        }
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
            for (low, end) in undriven_part(df, sig).iter() {
                let bits = signal_name(design, sig, low, end - low);
                diags.push(Diagnostic::new(
                    Code::Undriven,
                    s.span,
                    format!("'{bits}' is read but never driven"),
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

/// The bits of a signal that are read although only others have a driver.
fn undriven_part(df: &Dataflow, sig: SignalId) -> Ranges {
    let width = df.numbers.width(sig);
    let mut driven = Ranges::default();
    for d in df.drivers_of(sig) {
        if d.lsb == 0 && d.width >= width {
            return Ranges::default();
        }
        driven.add(d.lsb, d.lsb.saturating_add(d.width));
    }
    if driven.is_empty() {
        return driven;
    }
    let mut open = Ranges::default();
    for (low, end) in driven.missing(0, width) {
        open.add(low, end);
    }
    match open.is_empty() {
        true => open,
        false => used(df, sig, &open, 0, &mut 0),
    }
}

/// Which of `bits` more than a port reads, in the modules behind ports too.
/// Ways that join again are followed separately, `ports` counts them.
fn used(df: &Dataflow, sig: SignalId, bits: &Ranges, depth: usize, ports: &mut usize) -> Ranges {
    const DEPTH: usize = 64;
    const PORTS: usize = 1 << 16;
    let mut out = Ranges::default();
    for e in df.events.get(&sig).into_iter().flatten() {
        bits.within(e.low, e.end).for_each(|(a, b)| out.add(a, b));
    }
    for d in df.readers_of(sig) {
        let port = matches!(d.origin, Origin::PortIn { .. } | Origin::PortOut { .. });
        let read: Vec<(u32, u32)> = match port && depth < DEPTH && *ports < PORTS {
            true => {
                *ports += 1;
                let mut to = Ranges::default();
                for (a, b) in affected(&d.value, sig, bits).within(0, d.width) {
                    to.add(d.lsb.saturating_add(a), d.lsb.saturating_add(b));
                }
                let used = used(df, d.signal, &to, depth + 1, ports);
                used.iter().map(|(a, b)| (a - d.lsb, b - d.lsb)).collect()
            }
            false => vec![(0, d.width.max(1))],
        };
        for range in read {
            sources(&d.value, range, &mut |s, low, end| {
                if s == sig {
                    bits.within(low, end).for_each(|(a, b)| out.add(a, b));
                }
            });
        }
    }
    out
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
            for bit in 0..d.width.min(tw.saturating_sub(d.lsb)) {
                if edges > LIMIT * 16 {
                    return true;
                }
                sources(&d.value, (bit, bit + 1), &mut |s, low, end| {
                    edges += 1;
                    let Some(&(from, width)) = base.get(&s) else {
                        return;
                    };
                    for b in low..end.min(width) {
                        succ[from + b as usize].push(to + (d.lsb + bit) as usize);
                        edges += 1;
                    }
                });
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
