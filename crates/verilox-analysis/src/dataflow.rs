// SPDX-License-Identifier: Apache-2.0
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::num::NonZeroU32;
use std::sync::{Arc, OnceLock};

use verilox_diag::{Code, Diagnostic};
use verilox_elab::internal::{cell_arrays, connected, interface_ports, is_deep, wired, Tree};
use verilox_elab::ir::{Connection, Edge, ExprKind, ProcessKind};
use verilox_elab::{Design, Direction, InstanceId, InstanceKind, SignalId};
use verilox_span::internal::on_large_stack;
use verilox_span::Span;

use crate::clock::{Clock, Timing};
use crate::cone::{affected, sources};
use crate::exec::{self, cut, exact, Outcome, Reach};
use crate::index::{Lists, Numbers};
use crate::joint;
use crate::lint::{is_computed, Clocked, Lint};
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
    /// A net that is one net with others: by a port expression over `inout`
    /// ports, a `tran` gate or an `alias` in an instance.
    #[non_exhaustive]
    Joined {
        /// Instance that joins the nets.
        instance: InstanceId,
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

impl Origin {
    /// Whether the driver is one net with what it reads.
    pub(crate) fn is_connection(&self) -> bool {
        matches!(
            self,
            Origin::PortIn { .. } | Origin::PortOut { .. } | Origin::Joined { .. }
        )
    }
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
    /// The bits written, as a value that reads them.
    pub element: NodeRef,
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
    /// The bits read.
    pub element: NodeRef,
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
    /// Lint of the logic: multiple drivers, latches, combinational loops,
    /// races, sensitivity lists, case items that are never chosen, undriven
    /// and unused signals, and what could not be followed.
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
    /// Drivers that connections of ports in both directions stand for.
    pub(crate) joints: std::ops::Range<usize>,
    /// Those among them that bring what drives the rest of a net.
    pub(crate) from_outside: std::ops::Range<usize>,
    /// Bits connected to black boxes without a known output, which may read
    /// or drive them.
    pub(crate) unknown_pins: BySignal<Ranges>,
    /// Whether some value nests too deeply to recurse on any thread.
    deep: bool,
    pub(crate) wires: OnceLock<Wires>,
}

/// Port names that are outputs of a black-box cell (standard-cell
/// conventions).
fn is_cell_output(port: &str) -> bool {
    let p = port.to_ascii_uppercase();
    matches!(
        pin_name(&p),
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
            | "DO"
            | "DOUT"
            | "RDATA"
    )
}

/// A pin without its number.
fn pin_name(port: &str) -> &str {
    port.trim_end_matches(|c: char| c.is_ascii_digit())
}

/// Bit ranges of signals an expression names, most significant first,
/// for driving through an output connection.
pub(crate) fn targets(e: &verilox_elab::ir::Expr, out: &mut Vec<(SignalId, u32, u32)>) {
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
            .filter_map(|&i| self.drivers.get(i as usize))
    }

    /// Whether a sensitivity list watches `sig`.
    pub fn is_event(&self, sig: SignalId) -> bool {
        self.events.contains_key(&sig)
    }

    /// Drivers of a signal, as indexes.
    pub(crate) fn indexes_of(&self, sig: SignalId) -> &[u32] {
        self.numbers.get(sig).map_or(&[], |n| self.by_sig.of(n))
    }

    /// Drivers whose value reads `sig`, as indexes.
    pub(crate) fn reader_indexes(&self, sig: SignalId) -> &[u32] {
        self.numbers.get(sig).map_or(&[], |n| self.readers.of(n))
    }

    /// Whether a connection in both directions brings the driver of a port
    /// from the net outside.
    fn is_from_outside(&self, i: usize) -> bool {
        self.from_outside.contains(&i)
    }

    /// Whether the driver passes on what drives a port, or a part of a net.
    fn is_from_inside(&self, i: usize) -> bool {
        match self.joints.contains(&i) {
            true => !self.is_from_outside(i),
            false => matches!(self.drivers[i].origin, Origin::PortOut { .. }),
        }
    }

    /// The signal of a port whose value the driver passes on.
    fn port_behind(&self, i: usize) -> Option<SignalId> {
        let d = &self.drivers[i];
        let out = self.is_from_inside(i);
        out.then(|| d.value.signals().first().copied())?
    }

    /// Whether the driver gives a port back to a net that also drives it.
    fn is_way_back(&self, i: usize) -> bool {
        let port = self.port_behind(i).filter(|_| self.joints.contains(&i));
        let drivers = port.map_or(&[][..], |p| self.indexes_of(p));
        drivers.iter().any(|&i| self.is_from_outside(i as usize))
    }

    /// The bits that the driver never leaves to others with z, also not
    /// behind the port that it passes on. `known` has those of the drivers
    /// looked at before.
    fn held_bits(&self, i: usize, known: &mut HashMap<usize, Ranges>) -> Ranges {
        if let Some(held) = known.get(&i) {
            return held.clone();
        }
        // Outputs connected to each other come back here.
        known.insert(i, Ranges::default());
        let d = &self.drivers[i];
        let out = self.is_from_inside(i);
        let parts = exec::concat_parts(&d.value).map_or(std::slice::from_ref(&d.value), |p| p.0);
        let mut held = Ranges::default();
        let mut at = d.lsb;
        for part in parts.iter().rev() {
            let end = match (parts, part.width()) {
                ([_, _, ..], Some(width)) => at.saturating_add(width),
                _ => d.lsb.saturating_add(d.width),
            };
            match &**part {
                Node::Signal { signal, lsb, width } if out => {
                    let to = |bit: u32| at.saturating_add(bit - lsb);
                    let mut driven = Ranges::default();
                    for (i, _, low, end) in
                        self.drivers_in(*signal, *lsb, lsb.saturating_add(*width))
                    {
                        if self.is_from_outside(i) {
                            continue;
                        }
                        driven.add(low, end);
                        for (low, end) in self.held_bits(i, known).within(low, end) {
                            held.add(to(low), to(end));
                        }
                    }
                    for (low, end) in driven.missing(*lsb, lsb.saturating_add(*width)) {
                        held.add(to(low), to(end));
                    }
                }
                v if v.has_z() => {}
                _ => held.add(at, end),
            }
            at = end;
        }
        known.insert(i, held.clone());
        held
    }

    /// Drivers that an edge of some of the bits of `sig` triggers.
    pub(crate) fn triggered(&self, sig: SignalId, bits: &Ranges) -> BTreeSet<usize> {
        let events = self.events.get(&sig).into_iter().flatten();
        events
            .filter(|e| e.edge && bits.within(e.low, e.end).next().is_some())
            .flat_map(|e| self.by_process.of(e.process))
            .map(|&i| i as usize)
            .collect()
    }
}

/// The direction of `sig` when it is a port of a top module, or a signal of
/// the interface behind one.
fn top_direction(design: &Design, sig: SignalId) -> Option<Direction> {
    let mut at = sig.instance();
    let is_top = design.tops.contains(&at);
    if !is_top && design[at].kind != InstanceKind::Interface {
        return None;
    }
    let name = &design[at].signals.get(sig.index())?.name;
    if is_top {
        return design[at].port(name).map(|p| p.direction);
    }
    while design[at].kind == InstanceKind::Interface {
        let parent = design[at].parent?;
        let mut ports = interface_ports(&design[parent]).iter();
        if let Some(p) = ports.find(|p| p.interface == at) {
            let mut modports = design[at].modports.iter();
            let modport = p.modport.as_ref();
            let modport = modport.and_then(|m| modports.find(|x| x.name == *m));
            let listed = modport.filter(|_| at == sig.instance());
            let listed = listed.and_then(|m| m.members.iter().find(|(n, _)| n == name));
            return Some(listed.map_or(Direction::InOut, |(_, d)| *d));
        }
        at = parent;
    }
    None
}

/// Whether `sig` is a port of a top module other than an input.
pub(crate) fn is_output(design: &Design, sig: SignalId) -> bool {
    top_direction(design, sig).is_some_and(|d| d != Direction::In)
}

/// What is outside a top module drives the bits of the interfaces behind its
/// ports that nothing in it drives.
fn outside_drivers(design: &Design, drivers: &mut Vec<Driver>) {
    let mut open: BTreeMap<SignalId, Ranges> = BTreeMap::new();
    for &top in &design.tops {
        for p in interface_ports(&design[top]) {
            let mut inside = vec![p.interface];
            while let Some(id) = inside.pop() {
                let signals = (0..design[id].signals.len()).map(|k| SignalId::new(id, k));
                let given = |s: &SignalId| top_direction(design, *s) != Some(Direction::Out);
                open.extend(signals.filter(given).map(|s| (s, Ranges::default())));
                inside.extend(design[id].children.iter().copied());
            }
        }
    }
    if open.is_empty() {
        return;
    }
    for d in drivers.iter() {
        if let Some(bits) = open.get_mut(&d.signal) {
            bits.add(d.lsb, d.lsb.saturating_add(d.width));
        }
    }
    for (signal, bits) in open {
        let Some(s) = design[signal.instance()].signals.get(signal.index()) else {
            continue;
        };
        for (lsb, end) in bits.missing(0, total_width(design, signal)) {
            drivers.push(Driver {
                signal,
                lsb,
                width: end - lsb,
                value: Node::Unknown(Vec::new()).into(),
                origin: Origin::External,
                kind: DriverKind::Comb,
                span: s.span,
            });
        }
    }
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
    /// Memories that processes write, and the bits each write can change.
    writers: Vec<(SignalId, ProcessId, Reach)>,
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
    for f in &design[id].functions {
        found.lint.case_items(&f.body);
    }
    for (index, p) in design[id].processes.iter().enumerate() {
        let out: Outcome = exec::run(design, id, p);
        let edge = is_edge_triggered(p);
        let (mut listed, mut computed) = (Vec::new(), Vec::new());
        for e in &p.events {
            let edge = e.edge != Edge::Any;
            let mut named = e.expr.signals();
            let first = found.events.len();
            let value = exec::value(design, id, &e.expr);
            value.visit(&mut |n| {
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
            match !edge && is_computed(&value) {
                true => computed.push(value),
                false => listed.extend(found.events[first..].iter().map(|e| e.0)),
            }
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
        let assigned = out.values.iter();
        let assigned = assigned.map(|(s, seg)| SignalBits::new(*s, seg.lsb, seg.width));
        let assigned: Vec<SignalBits> = assigned
            .chain(out.mem_writes.iter().map(|w| SignalBits::all(w.sig)))
            .collect();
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
        lint.sensitivity(design, p, (&listed, &computed), &assigned, values);
        lint.read_first(p, &out.reads, &out.values);
        let loads = out.values.iter().map(|(_, seg)| &seg.node);
        lint.resets(design, p.span, &timing, assigned.iter().copied().zip(loads));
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
                value: exec::held_apart(&seg.node),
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
            found.writers.push((w.sig, (id, index), w.reach));
            found.mem_writes.entry(w.sig).or_default().push(WritePort {
                clock: timing.clock.clone(),
                enables: w.conds,
                address: w.addr,
                lsb: w.lsb,
                width: w.width,
                data: w.data,
                element: w.element,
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
    let run = || {
        let mut found = Found::default();
        run_processes(design, instance, &mut found);
        let mut drivers = std::mem::take(&mut found.drivers);
        drivers.extend(memory_drivers(design, &found.mem_writes));
        drivers
    };
    let inst = &design[instance];
    let bodies = inst.processes.iter().map(|p| Tree::Stmt(&p.body));
    match inst.functions.is_empty() && !is_deep(bodies) {
        true => run(),
        false => on_large_stack(run),
    }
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
    let mut elements: HashMap<InstanceId, (u32, u32)> = HashMap::new();
    for &id in &order {
        let arrays = cell_arrays(design, id).into_iter();
        elements.extend(arrays.map(|(c, k, count)| (c, (k, count))));
        run_processes(design, id, &mut found);
        df.drivers.append(&mut found.drivers);
        let inst = &design[id];
        if inst.kind == InstanceKind::Blackbox {
            let element = elements.remove(&id);
            cell_drivers(design, &mut df, id, element);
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
    outside_drivers(design, &mut df.drivers);
    joint::connect(design, &mut df, &order);
    df.drivers.shrink_to_fit();
    df.numbers = Numbers::new(design);
    let number = |s: SignalId| df.numbers.get(s).map(|n| n as u32);
    let driven = (0..).zip(&df.drivers);
    let driven: Vec<(u32, u32)> = driven
        .filter_map(|(i, d)| Some((number(d.signal)?, i)))
        .collect();
    df.by_sig = Lists::new(df.numbers.len(), &driven);
    drop(driven);
    df.deep = df.drivers.iter().any(|d| d.value.is_deep());
    df.readers = readers(&df);
    index_processes(&mut df, &found.events, &found.writers);
    df.proc_reads = found.proc_reads;
    infer_registers(&mut df, &found.timing);
    infer_memories(&mut df, found.mem_writes);
    check(design, &mut df, &order, &found.task_reads, &found.writers);
    let lint: Vec<Diagnostic> = found.lint.finish(design, &df).collect();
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

/// The drivers that read each signal.
pub(crate) fn readers(df: &Dataflow) -> Lists {
    let mut read = Vec::with_capacity(df.drivers.len());
    let mut signals = Vec::new();
    for (i, d) in (0..).zip(&df.drivers) {
        d.value.add_signals(&mut signals);
        let numbers = signals.drain(..).filter_map(|s| df.numbers.get(s));
        read.extend(numbers.map(|n| (n as u32, i)));
    }
    Lists::new(df.numbers.len(), &read)
}

fn index_processes(
    df: &mut Dataflow,
    events: &[(SignalBits, bool, ProcessId)],
    writers: &[(SignalId, ProcessId, Reach)],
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
    for (memory, process, _) in writers {
        let process = numbers.get(process);
        writes.entry(*memory).or_default().extend(process);
    }
    let mut loads: Vec<(u32, u32)> = Vec::new();
    for (i, d) in (0..).zip(&df.drivers) {
        let pair = |p: &usize| (*p as u32, i);
        match d.origin {
            Origin::Process {
                instance, index, ..
            } => loads.extend(numbers.get(&(instance, index)).map(pair)),
            Origin::MemoryWrite => {
                loads.extend(writes.get(&d.signal).into_iter().flatten().map(pair));
            }
            _ => {}
        }
    }
    df.by_process = Lists::new(numbers.len(), &loads);
}

fn port_drivers(design: &Design, df: &mut Dataflow, id: InstanceId) {
    let inst = &design[id];
    for (c, port, index) in connected(inst) {
        let Some((port, index)) = port.zip(index) else {
            continue;
        };
        let child_sig = SignalId::new(id, index);
        let Some(expr) = &c.expr else { continue };
        match port.direction {
            Direction::In => df.drivers.push(Driver {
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
                    let value = exact(cut(port.clone(), lo, width, total.max(child_w)), width);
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
            Direction::InOut | Direction::Ref | Direction::Interface => {}
        }
    }
}

/// Drivers from the outputs of a black-box cell. The nets of a cell none of
/// whose pins is known to be one go to [`Dataflow::unknown_pins`].
fn cell_drivers(design: &Design, df: &mut Dataflow, id: InstanceId, element: Option<(u32, u32)>) {
    let inst = &design[id];
    let named = inst
        .connections
        .iter()
        .any(|c| c.port.parse::<usize>().is_err());
    let pins: Vec<String> = inst
        .connections
        .iter()
        .map(|c| c.port.to_ascii_uppercase())
        .collect();
    // An adder has its sum on S, a cell with another result is selected or
    // set by it.
    let is_sum = |p: &str| matches!(pin_name(p), "S" | "SUM" | "CO" | "COUT");
    let selected = pins.iter().any(|p| is_cell_output(p) && !is_sum(p));
    let is_out = |port: &str| match named {
        true if selected && pin_name(&port.to_ascii_uppercase()) == "S" => false,
        true => is_cell_output(port),
        false => port == "0",
    };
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
    let known = |c: &Connection| is_out(&c.port) && c.expr.is_some();
    if !inst.connections.iter().any(known) {
        let mut nets = Vec::new();
        let pins = inst.connections.iter().filter_map(|c| c.expr.as_ref());
        pins.for_each(|e| targets(e, &mut nets));
        for (signal, lsb, width) in nets {
            let bits = df.unknown_pins.entry(signal).or_default();
            bits.add(lsb, lsb.saturating_add(width));
        }
        return;
    }
    for c in inst.connections.iter().filter(|c| is_out(&c.port)) {
        let Some(expr) = &c.expr else { continue };
        let mut parts = Vec::new();
        targets(expr, &mut parts);
        // LRM 23.3.3.5: only one element of an array can drive a bit, so each
        // has its part of a connection that can be split.
        let mut top: u32 = parts.iter().map(|p| p.2).fold(0, u32::saturating_add);
        let (low, end) = match element {
            Some((k, count)) if top.is_multiple_of(count) => {
                (top / count * k, top / count * (k + 1))
            }
            _ => (0, top),
        };
        for (sig, lsb, width) in parts {
            let high = top.min(end);
            top = top.saturating_sub(width);
            if high <= top.max(low) {
                continue;
            }
            let (lsb, width) = (lsb + top.max(low) - top, high - top.max(low));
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
            let inverse = || Node::logic("!", vec![cond.clone()]).into();
            let branches = [
                is_const(then).then(|| (cond.clone(), then, els)),
                is_const(els).then(|| (inverse(), els, then)),
            ];
            let mut resets = branches.into_iter().flatten();
            let Some((when, value, rest)) = resets.find(|(when, ..)| timing.is_reset(when)) else {
                break;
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
                && !timing.is_reset(cond)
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
                        element: n.clone().into(),
                    });
                }
            }
        });
    }
    // What a write needs of a memory is read on its clock edge.
    let mut inside = Vec::new();
    for (target, ports) in &writes {
        for value in ports
            .iter()
            .flat_map(|w| [&w.data, &w.address].into_iter().chain(&w.enables))
        {
            value.visit(&mut |n| {
                if let Node::Dynamic { signal, index, .. } = n {
                    let port = ReadPort {
                        address: index.clone(),
                        target: *target,
                        synchronous: true,
                        element: n.clone().into(),
                    };
                    inside.push((*signal, port));
                }
            });
        }
    }
    for (sig, port) in inside {
        if let Some(r) = reads.get_mut(&sig).filter(|r| !r.contains(&port)) {
            r.push(port);
        }
    }
    for (sig, w) in writes {
        df.memories.push(Memory {
            signal: sig,
            writes: w,
            reads: reads.remove(&sig).unwrap_or_default(),
        });
    }
}

/// A driven bit range, the process it comes from, and the driver.
struct DrivenRange {
    bits: (u32, u32),
    process: Option<(InstanceId, usize)>,
    driver: usize,
}

fn process_of(d: &Driver) -> Option<ProcessId> {
    match d.origin {
        Origin::Process {
            instance, index, ..
        } => Some((instance, index)),
        _ => None,
    }
}

/// Where a second process writes bits of a memory that others drive, and what
/// to say about it. Two plain `always` blocks may write one memory, which has
/// two ports then.
fn shared_memory(
    design: &Design,
    df: &Dataflow,
    writes: &[(ProcessId, Reach)],
    ranges: &[DrivenRange],
) -> Option<(Span, String)> {
    const PAIRS: usize = 1 << 20;
    if writes.len().saturating_mul(writes.len() + ranges.len()) > PAIRS {
        return None;
    }
    let process = |(instance, index): ProcessId| design[instance].processes.get(index);
    // LRM 9.2.2.4: no other process may write what always_ff does.
    let strict = |p: ProcessId| process(p).is_some_and(|p| p.kind == ProcessKind::AlwaysFf);
    for (k, (own, reach)) in writes.iter().enumerate() {
        let single = ranges.iter().find(|r| {
            let bits = Reach::exact(r.bits.0, r.bits.1.saturating_sub(r.bits.0));
            r.process != Some(*own) && reach.meets(&bits)
        });
        if let Some(r) = single {
            return Some((df.drivers[r.driver].span, String::new()));
        }
        let other = writes[k + 1..].iter().find(|(other, bits)| {
            other != own && (strict(*own) || strict(*other)) && reach.meets(bits)
        });
        if let Some((other, _)) = other {
            let span = process(*other)?.span;
            return Some((span, ", which always_ff does not allow".into()));
        }
    }
    None
}

/// Whether a driver is the value a variable is declared with.
fn is_initializer(design: &Design, d: &Driver) -> bool {
    let signals = &design[d.signal.instance()].signals;
    let declared = signals.get(d.signal.index()).map(|s| s.span);
    d.kind == DriverKind::Initial && declared.is_some_and(|s| d.span.cover(s) == d.span)
}

/// LRM 9.2.2.2: where `always_comb` or `always_latch` assigns bits that an
/// `initial` block sets, which only the declaration may do.
fn set_initially(design: &Design, df: &Dataflow, signal: SignalId) -> Option<(Span, String)> {
    let kind = |d: &Driver| match d.origin {
        Origin::Process { kind, .. } => Some(kind),
        _ => None,
    };
    // The first value of a primitive is part of its table.
    let tables: HashSet<Span> = df
        .drivers_of(signal)
        .filter(|d| kind(d) != Some(ProcessKind::Initial))
        .map(|d| d.span)
        .collect();
    let mut initial = Ranges::default();
    for d in df.drivers_of(signal) {
        let own = is_initializer(design, d) || tables.contains(&d.span);
        if kind(d) == Some(ProcessKind::Initial) && !own {
            initial.add(d.lsb, d.lsb.saturating_add(d.width));
        }
    }
    let strict = |k: &ProcessKind| matches!(k, ProcessKind::AlwaysComb | ProcessKind::AlwaysLatch);
    df.drivers_of(signal)
        .filter(|_| !initial.is_empty())
        .find_map(|d| {
            let kind = kind(d).filter(strict)?;
            let end = d.lsb.saturating_add(d.width);
            let more = format!(", {} and an initial block", kind.as_str());
            initial.within(d.lsb, end).next().map(|_| (d.span, more))
        })
}

fn of_one_process(x: &DrivenRange, y: &DrivenRange) -> bool {
    x.process.is_some() && x.process == y.process
}

/// The first bits that driver number `i` has in common with another one.
fn shared_bits(ranges: &[DrivenRange], i: usize) -> (u32, u32) {
    let own = ranges.iter().filter(|r| r.driver == i);
    let shared = own.flat_map(|r| {
        let others = ranges
            .iter()
            .filter(|o| o.driver != i && !of_one_process(r, o));
        others.map(|o| (r.bits.0.max(o.bits.0), r.bits.1.min(o.bits.1)))
    });
    let shared = shared.filter(|(low, end)| low < end).min();
    shared.unwrap_or((0, u32::MAX))
}

/// The later driver of two overlapping ranges from different processes,
/// latest over all such pairs found. Sweeps the ranges by low bit keeping
/// the furthest-reaching earlier range and the furthest-reaching one from
/// another process, so a wide bus driven bit by bit stays linear.
fn overlap(ranges: &mut [DrivenRange]) -> Option<usize> {
    let same = of_one_process;
    ranges.sort_by_key(|r| r.bits.0);
    let mut first: Option<&DrivenRange> = None;
    let mut second: Option<&DrivenRange> = None;
    let mut hit: Option<usize> = None;
    for r in ranges.iter() {
        let other = match first {
            Some(f) if !same(f, r) => Some(f),
            _ => second,
        };
        if let Some(p) = other.filter(|p| p.bits.1 > r.bits.0) {
            let later = p.driver.max(r.driver);
            hit = Some(hit.map_or(later, |h| h.max(later)));
        }
        match first {
            Some(f) if r.bits.1 <= f.bits.1 => {
                if !same(f, r) && second.is_none_or(|s| r.bits.1 > s.bits.1) {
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
    writers: &[(SignalId, ProcessId, Reach)],
) {
    let name = |s: SignalId| signal_name(design, s, 0, u32::MAX);
    let mut diags = Vec::new();
    let mut written: HashMap<SignalId, Vec<(ProcessId, Reach)>> = HashMap::new();
    for (memory, process, reach) in writers {
        written.entry(*memory).or_default().push((*process, *reach));
    }
    let mut ranges: Vec<DrivenRange> = Vec::new();
    let mut known = HashMap::new();
    for (n, sig) in signal_ids(design).into_iter().enumerate() {
        ranges.clear();
        for &i in df.by_sig.of(n) {
            let i = i as usize;
            let d = &df.drivers[i];
            if matches!(d.kind, DriverKind::Initial | DriverKind::Memory) || df.is_from_outside(i) {
                continue;
            }
            ranges.push(DrivenRange {
                bits: (d.lsb, d.lsb.saturating_add(d.width)),
                process: process_of(d),
                driver: i,
            });
        }
        // LRM 6.6.3: a wired net combines its drivers.
        let inst = &design[sig.instance()];
        let signal = inst.signals.get(sig.index());
        if signal.is_some_and(|s| wired(inst, &s.name).is_some()) {
            continue;
        }
        let writes = written.get(&sig).map_or(&[][..], |w| w);
        if overlap(&mut ranges).is_some() || !writes.is_empty() {
            let held = |r: DrivenRange| {
                let held = df.held_bits(r.driver, &mut known);
                let parts: Vec<_> = held.iter().map(|bits| DrivenRange { bits, ..r }).collect();
                parts
            };
            ranges = ranges.drain(..).flat_map(held).collect();
        }
        let several = overlap(&mut ranges).map(|i| {
            let (low, end) = shared_bits(&ranges, i);
            let bits = signal_name(design, sig, low, end - low);
            (df.drivers[i].span, bits, String::new())
        });
        let several = several.or_else(|| {
            shared_memory(design, df, writes, &ranges).map(|(span, more)| (span, name(sig), more))
        });
        let whole = |(span, more)| (span, name(sig), more);
        let several = several.or_else(|| set_initially(design, df, sig).map(whole));
        if let Some((span, bits, more)) = several {
            let message = format!("'{bits}' has more than one driver{more}");
            diags.push(Diagnostic::new(Code::MultiDriver, span, message));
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
            let is_port = || inst.port(&s.name).is_some() || top_direction(design, sig).is_some();
            let unknown = df.unknown_pins.contains_key(&sig);
            // A port that nothing behind it reads is no use.
            let only_ports = || {
                let port = |d: &Driver| d.origin.is_connection();
                let mut all = Ranges::default();
                all.add(0, df.numbers.width(sig).max(1));
                let others = df.proc_reads.contains(&sig) || task_reads.contains(&sig);
                !others && df.readers_of(sig).all(port) && used(df, sig, &all, 0, &mut 0).is_empty()
            };
            let out = top_direction(design, sig) == Some(Direction::Out);
            if out && !read && !driven && !unknown {
                let message = format!("output '{}' is never driven", name(sig));
                diags.push(Diagnostic::new(Code::Undriven, s.span, message));
            }
            if read && !driven && !unknown && !tops_in.contains(&sig) && !only_ports() {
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
            let once = |d: &Driver| is_initializer(design, d).then(|| d.value.signals());
            let once: Option<Vec<_>> = df.drivers_of(sig).filter(|_| read).map(once).collect();
            let mut followed = once.unwrap_or_default().concat();
            followed.retain(|&s| df.drivers_of(s).any(|d| d.kind != DriverKind::Initial));
            if !followed.is_empty() {
                let names: Vec<String> = followed
                    .iter()
                    .map(|s| format!("'{}'", signal_name(design, *s, 0, u32::MAX)))
                    .collect();
                let message = format!(
                    "initializer of variable '{}' runs only once, it does not follow {}",
                    name(sig),
                    names.join(", ")
                );
                diags.push(Diagnostic::new(Code::InitOnce, s.span, message));
            }
            if driven && !read && !unknown && !is_port() {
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

/// The bits of a signal that are read although only others have a driver or
/// may have one behind a black box.
fn undriven_part(df: &Dataflow, sig: SignalId) -> Ranges {
    let width = df.numbers.width(sig);
    let mut driven = Ranges::default();
    for d in df.drivers_of(sig) {
        if d.lsb == 0 && d.width >= width {
            return Ranges::default();
        }
        driven.add(d.lsb, d.lsb.saturating_add(d.width));
    }
    for (low, end) in df.unknown_pins.get(&sig).iter().flat_map(|r| r.iter()) {
        driven.add(low, end);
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
        let port = d.origin.is_connection();
        let read: Vec<(u32, u32)> = match port && depth < DEPTH && *ports < PORTS {
            true => {
                *ports += 1;
                let mut to = Ranges::default();
                for (a, b) in affected(&d.value, sig, bits).within(0, d.width) {
                    to.add(d.lsb.saturating_add(a), d.lsb.saturating_add(b));
                }
                if to.is_empty() {
                    continue;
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
        for &i in df.indexes_of(*s) {
            let i = i as usize;
            let d = &df.drivers[i];
            if d.kind != DriverKind::Comb || d.origin == Origin::External || df.is_way_back(i) {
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
            let i = i as usize;
            let d = &df.drivers[i];
            let comb = d.kind == DriverKind::Comb && d.origin != Origin::External;
            df.numbers
                .get(d.signal)
                .filter(|_| comb && !df.is_way_back(i))
        })
    };
    let successors = |s: usize| {
        let mut out: Vec<usize> = comb(s).collect();
        out.sort_unstable();
        out.dedup();
        out
    };
    let mut index: Vec<Option<NonZeroU32>> = vec![None; sigs.len()];
    let mut low = index.clone();
    let mut on_stack = vec![false; sigs.len()];
    let mut stack: Vec<usize> = Vec::new();
    let mut work: Vec<(usize, Vec<usize>)> = Vec::new();
    let mut next = NonZeroU32::MIN;
    let mut out = Vec::new();
    for root in 0..sigs.len() {
        if index[root].is_some() {
            continue;
        }
        let mut enter = Some(root);
        loop {
            if let Some(v) = enter.take() {
                index[v] = Some(next);
                low[v] = Some(next);
                next = next.saturating_add(1);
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
                    i if on_stack[w] => low[v] = low[v].min(i),
                    _ => {}
                }
                continue;
            }
            work.pop();
            if let Some((parent, _)) = work.last() {
                low[*parent] = low[*parent].min(low[v]);
            }
            if index[v] == low[v] {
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
