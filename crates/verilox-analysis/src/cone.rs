// SPDX-License-Identifier: Apache-2.0
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use verilox_elab::{Design, InstanceId, SignalId};

use crate::dataflow::{is_output, Dataflow, Driver, DriverKind, FanIn, Origin};
use crate::node::{is_replication, ByPart, BySignal, Node, NodeRef};
use crate::ranges::Ranges;
use crate::select::SignalBits;

/// What bits of a signal depend on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct BitCone {
    /// Where the cone ends: bits without a driver in the design, and
    /// outputs of registers and memories.
    pub bits: Vec<SignalBits>,
    /// Black-box cells on the way.
    pub cells: BTreeSet<InstanceId>,
}

/// One driver on a path between two signals.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct PathStep {
    /// Index of the driver in [`Dataflow::drivers`].
    pub driver: usize,
    /// The bits it drives that are on the path.
    pub bits: SignalBits,
}

const ALL: (u32, u32) = (0, u32::MAX);

/// How the bits of an operator's result depend on the bits of its operands.
enum Mapping {
    /// Each bit on the bits at the same position.
    Same,
    /// Each bit on the bits at the same position and below.
    Below,
    /// The first operand moved up by a constant, or down when negative.
    Shift(i64),
    /// The first operand moved by the second one: up, or down.
    Move {
        up: bool,
    },
    Concat,
    /// Copies of the operand side by side.
    Repeat,
    /// Each bit on every bit.
    Mixed,
}

fn mapping(op: &str, args: &[NodeRef]) -> Mapping {
    match (op, args) {
        ("{}", _) => Mapping::Concat,
        (_, [_]) if is_replication(op) => Mapping::Repeat,
        ("~" | "$signed" | "$unsigned", [_]) | ("&" | "|" | "^" | "~^", [_, _]) => Mapping::Same,
        ("+" | "-", [_] | [_, _]) | ("*", [_, _]) => Mapping::Below,
        ("<<" | "<<<" | ">>" | ">>>", [_, by]) => {
            let up = op.starts_with('<');
            let by = match &**by {
                Node::Const(v) => v.to_u64().and_then(|n| i64::try_from(n).ok()),
                _ => None,
            };
            // Any count over the largest width gives the same bits.
            match by.map(|n| n.min(1 << 30)) {
                Some(n) => Mapping::Shift(if up { n } else { -n }),
                None => Mapping::Move { up },
            }
        }
        _ => Mapping::Mixed,
    }
}

fn moved(at: u32, by: i64) -> u32 {
    match at {
        u32::MAX => u32::MAX,
        _ => i64::from(at).saturating_add(by).clamp(0, ALL.1.into()) as u32,
    }
}

/// `low..end` in an operand of `width` bits: the highest bit stands for the
/// bits above it when the operator extends its sign, which are 0 otherwise.
fn in_operand((low, end): (u32, u32), width: Option<u32>, signed: bool) -> (u32, u32) {
    match width {
        Some(w) if signed && end > w && w > 0 => (low.min(w - 1), w),
        _ => (low, end),
    }
}

/// The bits that a select at a run-time index can read, going by the width of
/// the index.
fn reached(n: &Node) -> (u32, u32) {
    let Node::Dynamic {
        index,
        signed,
        width,
        stride,
        bias,
        ..
    } = n
    else {
        return ALL;
    };
    let Some(bits) = index.width().filter(|w| (1..32).contains(w)) else {
        return ALL;
    };
    let (least, most) = match signed {
        true => (-(1i64 << (bits - 1)), (1i64 << (bits - 1)) - 1),
        false => (0, (1i64 << bits) - 1),
    };
    let at = |k: i64| bias.saturating_add(k.saturating_mul(*stride));
    let (a, b) = (at(least), at(most));
    let end = a.max(b).saturating_add(i64::from(*width));
    let bit = |at: i64| u32::try_from(at.max(0)).unwrap_or(u32::MAX);
    (bit(a.min(b)), bit(end))
}

/// Calls `f` with the bits of signals that bits `low..end` of `n` depend on.
pub(crate) fn sources(n: &NodeRef, range: (u32, u32), f: &mut impl FnMut(SignalId, u32, u32)) {
    let known = ByPart::default();
    Sources { f, known }.of(n, range);
}

struct Sources<'f, F> {
    f: &'f mut F,
    /// The bits of each part that were followed.
    known: ByPart<Vec<(u32, u32)>>,
}

impl<F: FnMut(SignalId, u32, u32)> Sources<'_, F> {
    fn of(&mut self, mut n: &NodeRef, (low, mut end): (u32, u32)) {
        // Long chains of conditions nest in the last branch.
        loop {
            end = end.min(n.width().unwrap_or(u32::MAX));
            if low >= end {
                return;
            }
            if let Some(part) = n.part() {
                let known = self.known.entry(part).or_default();
                if known.iter().any(|r| r.0 <= low && end <= r.1) {
                    return;
                }
                known.push((low, end));
            }
            match &**n {
                Node::Mux {
                    cond,
                    then_value,
                    else_value,
                    ..
                } => {
                    self.of(cond, ALL);
                    self.of(then_value, (low, end));
                    n = else_value;
                }
                _ => return self.of_operands(n, (low, end)),
            }
        }
    }

    fn of_operands(&mut self, n: &Node, (low, end): (u32, u32)) {
        match n {
            Node::Const(_) | Node::Hold => {}
            Node::Signal { signal, lsb, .. } => {
                (self.f)(*signal, lsb.saturating_add(low), lsb.saturating_add(end));
            }
            Node::Slice { base, lsb, .. } => {
                self.of(base, (lsb.saturating_add(low), lsb.saturating_add(end)));
            }
            Node::Dynamic { signal, index, .. } => {
                let (low, end) = reached(n);
                (self.f)(*signal, low, end);
                self.of(index, ALL);
            }
            Node::Select { .. } | Node::Mux { .. } | Node::Unknown(_) => {
                n.operands().for_each(|a| self.of(a, ALL));
            }
            Node::Op {
                op,
                args,
                width,
                signed,
            } => {
                let mut take = |args: &[NodeRef], range: (u32, u32)| {
                    for a in args {
                        self.of(a, in_operand(range, a.width(), *signed));
                    }
                };
                match mapping(op, args) {
                    Mapping::Same => take(args, (low, end)),
                    Mapping::Below => take(args, (0, end)),
                    Mapping::Mixed => take(args, ALL),
                    Mapping::Shift(by) => {
                        let (low, end) = (moved(low, -by), moved(end, -by));
                        let sign = op == ">>>" && *signed;
                        let end = if sign { end } else { end.min(*width) };
                        if low < end {
                            take(&args[..1], (low, end));
                        }
                    }
                    Mapping::Move { up } => {
                        take(&args[..1], if up { (0, end) } else { (low, u32::MAX) });
                        take(&args[1..], ALL);
                    }
                    Mapping::Repeat => {
                        let w = args[0].width().unwrap_or(u32::MAX).max(1);
                        let one = low / w == (end - 1) / w;
                        let part = (low % w, (end - 1) % w + 1);
                        take(args, if one { part } else { ALL });
                    }
                    Mapping::Concat => {
                        let mut at = 0u32;
                        for (i, a) in args.iter().enumerate().rev() {
                            let Some(w) = a.width() else {
                                if at < end {
                                    take(&args[..=i], ALL);
                                }
                                break;
                            };
                            let next = at.saturating_add(w);
                            let part = (low.max(at) - at, end.min(next).saturating_sub(at));
                            take(std::slice::from_ref(a), part);
                            at = next;
                        }
                    }
                }
            }
        }
    }
}

/// The bits of `n` that depend on `bits` of `signal`.
pub(crate) fn affected(n: &NodeRef, signal: SignalId, bits: &Ranges) -> Ranges {
    let known = ByPart::default();
    Affected {
        signal,
        bits,
        known,
    }
    .of(n)
}

struct Affected<'a> {
    signal: SignalId,
    bits: &'a Ranges,
    /// The answer for each part.
    known: ByPart<Ranges>,
}

impl Affected<'_> {
    fn of(&mut self, n: &NodeRef) -> Ranges {
        match &**n {
            Node::Const(_) | Node::Hold => return Ranges::default(),
            Node::Signal { signal, .. } if *signal != self.signal => return Ranges::default(),
            _ => {}
        }
        let part = n.part();
        if let Some(known) = part.and_then(|p| self.known.get(&p)) {
            return known.clone();
        }
        let out = self.of_choice(n);
        self.known.extend(part.map(|p| (p, out.clone())));
        out
    }

    fn of_choice(&mut self, n: &NodeRef) -> Ranges {
        let mut out = Ranges::default();
        let mut n = n;
        // Long chains of conditions nest in the last branch.
        while let Node::Mux {
            cond,
            then_value,
            else_value,
            ..
        } = &**n
        {
            if !self.of(cond).is_empty() {
                out.add(0, n.width().unwrap_or(u32::MAX));
                return out;
            }
            let then = self.of(then_value);
            then.iter().for_each(|(a, b)| out.add(a, b));
            n = else_value;
            if n.part().is_some() {
                let last = self.of(n);
                last.iter().for_each(|(a, b)| out.add(a, b));
                return out;
            }
        }
        let all = self.reached(n);
        for (low, end) in all.within(0, n.width().unwrap_or(u32::MAX)) {
            out.add(low, end);
        }
        out
    }

    fn any(&mut self, args: &[NodeRef]) -> bool {
        args.iter().any(|a| !self.of(a).is_empty())
    }

    /// The bits of an operand that an operator extends.
    fn extended(&mut self, a: &NodeRef, signed: bool) -> Ranges {
        let mut bits = self.of(a);
        if let Some(top) = a.width().and_then(|w| w.checked_sub(1)) {
            if signed && bits.within(top, top + 1).next().is_some() {
                bits.add(top, u32::MAX);
            }
        }
        bits
    }

    /// [`Affected::of`] a value other than a choice, with bits above its
    /// highest one.
    fn reached(&mut self, n: &Node) -> Ranges {
        let mut out = Ranges::default();
        let cut = |out: &mut Ranges, from: &Ranges, lsb: u32, width: u32| {
            let parts = from.within(lsb, lsb.saturating_add(width));
            parts.for_each(|(a, b)| out.add(a - lsb, b - lsb));
        };
        match n {
            Node::Const(_) | Node::Hold => {}
            Node::Signal { signal, lsb, width } => {
                if *signal == self.signal {
                    cut(&mut out, self.bits, *lsb, *width);
                }
            }
            Node::Slice { base, lsb, width } => cut(&mut out, &self.of(base), *lsb, *width),
            Node::Dynamic { signal, index, .. } => {
                let (low, end) = reached(n);
                let read = *signal == self.signal && self.bits.within(low, end).next().is_some();
                if read || !self.of(index).is_empty() {
                    out.add(ALL.0, ALL.1);
                }
            }
            Node::Select { .. } | Node::Mux { .. } | Node::Unknown(_) => {
                if n.operands().any(|a| !self.of(a).is_empty()) {
                    out.add(ALL.0, ALL.1);
                }
            }
            Node::Op {
                op,
                args,
                width,
                signed,
            } => match mapping(op, args) {
                Mapping::Same => {
                    for a in args {
                        let bits = self.extended(a, *signed);
                        bits.iter().for_each(|(a, b)| out.add(a, b));
                    }
                }
                Mapping::Below => {
                    for a in args {
                        let low = self.of(a).iter().next();
                        low.into_iter().for_each(|(a, _)| out.add(a, u32::MAX));
                    }
                }
                Mapping::Mixed => {
                    if self.any(args) {
                        out.add(ALL.0, ALL.1);
                    }
                }
                Mapping::Shift(by) => {
                    let sign = op == ">>>" && *signed;
                    let above = if sign { u32::MAX } else { *width };
                    for (a, b) in self.extended(&args[0], *signed).within(0, above) {
                        out.add(moved(a, by), moved(b, by));
                    }
                }
                Mapping::Move { up } => {
                    if self.any(&args[1..]) {
                        out.add(ALL.0, ALL.1);
                    }
                    for (a, b) in self.extended(&args[0], *signed).iter() {
                        let (low, end) = if up { (a, u32::MAX) } else { (0, b) };
                        out.add(low, end);
                    }
                }
                Mapping::Repeat => {
                    let step = args[0].width().unwrap_or(u32::MAX).max(1);
                    for (a, b) in self.of(&args[0]).iter() {
                        if (a, b) == (0, step) {
                            out.add(0, *width);
                            continue;
                        }
                        let copies = (0..*width).step_by(step as usize);
                        copies.for_each(|at| {
                            out.add(at.saturating_add(a), at.saturating_add(b));
                        });
                    }
                }
                Mapping::Concat => {
                    let mut at = 0u32;
                    for (i, a) in args.iter().enumerate().rev() {
                        let Some(w) = a.width() else {
                            if self.any(&args[..=i]) {
                                out.add(at, u32::MAX);
                            }
                            break;
                        };
                        for (a, b) in self.of(a).within(0, w) {
                            out.add(at.saturating_add(a), at.saturating_add(b));
                        }
                        at = at.saturating_add(w);
                    }
                }
            },
        }
        out
    }
}

/// Bits still to visit and bits already visited.
#[derive(Default)]
pub(crate) struct Front {
    waiting: BTreeMap<SignalId, Ranges>,
    pub seen: BySignal<Ranges>,
}

impl Front {
    pub fn add(&mut self, signal: SignalId, low: u32, end: u32) {
        let seen = self.seen.entry(signal).or_default();
        if seen.contains(low, end) {
            return;
        }
        if seen.is_empty() {
            seen.add(low, end);
            self.waiting.entry(signal).or_default().add(low, end);
            return;
        }
        for (low, end) in seen.missing(low, end) {
            seen.add(low, end);
            self.waiting.entry(signal).or_default().add(low, end);
        }
    }

    pub fn next(&mut self) -> Option<(SignalId, Ranges)> {
        self.waiting.pop_first()
    }
}

/// Finds the drivers that read some bits without a look at all that read
/// the signal, for a walk that comes back to it many times.
#[derive(Default)]
pub(crate) struct Readers {
    visits: BySignal<usize>,
    by_bit: BySignal<ByBits>,
}

/// Drivers by the bits `low..end` of a signal that they drive or read.
#[derive(Clone, Debug)]
pub(crate) struct ByBits {
    /// Sorted by the lowest bit.
    of: Vec<(u32, u32, usize)>,
    widest: u32,
}

impl ByBits {
    pub fn new(mut of: Vec<(u32, u32, usize)>) -> ByBits {
        of.sort_unstable();
        let widest = of.iter().map(|r| r.1 - r.0).max().unwrap_or(0);
        ByBits { of, widest }
    }

    /// The drivers that have some of the bits `low..end`.
    pub fn near(&self, low: u32, end: u32) -> impl Iterator<Item = usize> + '_ {
        let first = self
            .of
            .partition_point(|r| r.0.saturating_add(self.widest) <= low);
        let near = self.of[first..].iter().take_while(move |r| r.0 < end);
        near.filter(move |r| r.1 > low).map(|r| r.2)
    }
}

impl Readers {
    /// Indexes of drivers that may depend on `bits`.
    pub fn of<'d>(&mut self, df: &'d Dataflow, signal: SignalId, bits: &Ranges) -> Cow<'d, [u32]> {
        const FEW: usize = 8;
        let all = df.reader_indexes(signal);
        if all.len() < FEW {
            return all.into();
        }
        let visits = self.visits.entry(signal).or_default();
        *visits += 1;
        if *visits < FEW {
            return all.into();
        }
        let reads = self.by_bit.entry(signal).or_insert_with(|| {
            let mut reads = Vec::new();
            for &i in all {
                let mut read = Ranges::default();
                df.drivers[i as usize].value.visit_parts(&mut |n| match n {
                    Node::Signal {
                        signal: s,
                        lsb,
                        width,
                    } if *s == signal => read.add(*lsb, lsb.saturating_add(*width)),
                    n @ Node::Dynamic { signal: s, .. } if *s == signal => {
                        let (low, end) = reached(n);
                        read.add(low, end);
                    }
                    _ => {}
                });
                reads.extend(read.iter().map(|(low, end)| (low, end, i as usize)));
            }
            ByBits::new(reads)
        });
        let near = bits.iter().flat_map(|(low, end)| reads.near(low, end));
        let out: BTreeSet<usize> = near.collect();
        out.into_iter().map(|i| i as u32).collect()
    }
}

pub(crate) fn listed(ends: BTreeMap<SignalId, Ranges>) -> Vec<SignalBits> {
    let bits = |(s, r): (SignalId, Ranges)| -> Vec<SignalBits> {
        r.iter()
            .map(|(low, end)| SignalBits::new(s, low, end - low))
            .collect()
    };
    ends.into_iter().flat_map(bits).collect()
}

/// The bits a driver drives, one for a signal without a value.
pub(crate) fn driven(d: &Driver) -> (u32, u32) {
    (d.lsb, d.lsb.saturating_add(d.width.max(1)))
}

pub(crate) fn is_state(d: &Driver) -> bool {
    matches!(d.kind, DriverKind::Register | DriverKind::Memory)
}

impl Dataflow {
    /// The bits as a range inside the signal.
    pub(crate) fn inside(&self, bits: SignalBits) -> (u32, u32) {
        let size = self.numbers.width(bits.signal);
        (bits.lsb.min(size), bits.end().min(size))
    }

    /// Drivers of some of the bits `low..end` of a signal other than initial
    /// values, and the bits each drives.
    pub(crate) fn drivers_in(
        &self,
        signal: SignalId,
        low: u32,
        end: u32,
    ) -> impl Iterator<Item = (usize, &Driver, u32, u32)> {
        const MANY: usize = 16;
        let all = self.indexes_of(signal);
        let by_bit = match all.len() < MANY {
            true => None,
            false => self.wires().drivers.get(&signal),
        };
        let (all, mut near) = match by_bit {
            Some(by_bit) => (&[][..], by_bit.near(low, end).collect()),
            None => (all, Vec::new()),
        };
        near.sort_unstable();
        let all = all.iter().map(|&i| i as usize).chain(near);
        all.filter_map(move |i| self.driver_in(i, low, end))
    }

    fn driver_in(&self, i: usize, low: u32, end: u32) -> Option<(usize, &Driver, u32, u32)> {
        let d = self.drivers.get(i)?;
        let (first, last) = driven(d);
        let (low, end) = (low.max(first), end.min(last));
        (low < end && d.kind != DriverKind::Initial).then_some((i, d, low, end))
    }

    /// The only driver of some bits, when it drives them all.
    pub(crate) fn only_driver(&self, bits: SignalBits) -> Option<&Driver> {
        let end = bits.lsb.saturating_add(bits.width);
        let only = |drivers: &mut dyn Iterator<Item = usize>| {
            let mut found = drivers.filter_map(|i| self.driver_in(i, bits.lsb, end));
            let (_, d, low, high) = found.next()?;
            let whole = (low, high) == (bits.lsb, end);
            (whole && found.next().is_none()).then_some(d)
        };
        match self.wires().drivers.get(&bits.signal) {
            Some(all) => only(&mut all.near(bits.lsb, end)),
            None => only(&mut self.indexes_of(bits.signal).iter().map(|&i| i as usize)),
        }
    }

    /// Drivers of some of the bits.
    pub fn drivers_of_bits(&self, bits: SignalBits) -> impl Iterator<Item = &Driver> {
        let (low, end) = self.inside(bits);
        self.drivers_of(bits.signal).filter(move |d| {
            let (first, last) = driven(d);
            low.max(first) < end.min(last)
        })
    }

    /// Drivers whose value depends on some of the bits.
    pub fn readers_of_bits(&self, bits: SignalBits) -> impl Iterator<Item = &Driver> {
        let (low, end) = self.inside(bits);
        let mut read = Ranges::default();
        read.add(low, end);
        let used = |d: &&Driver| {
            let to = affected(&d.value, bits.signal, &read);
            let mut to = to.within(0, d.width.max(1));
            to.next().is_some()
        };
        let readers = || self.readers_of(bits.signal).filter(used).collect();
        let readers: Vec<&Driver> = self.roomy(readers);
        readers.into_iter()
    }

    /// What some bits of a signal depend on through combinational logic, bit
    /// by bit through selects, concatenations and bitwise operators. The
    /// cone also ends at every signal of `stop`.
    pub fn fan_in_bits(&self, of: SignalBits, stop: &BTreeSet<SignalId>) -> BitCone {
        self.roomy(|| self.cone_of(of, stop))
    }

    fn cone_of(&self, of: SignalBits, stop: &BTreeSet<SignalId>) -> BitCone {
        let mut front = Front::default();
        let mut own = BTreeSet::new();
        let (low, end) = self.inside(of);
        for (_, d, low, end) in self.drivers_in(of.signal, low, end) {
            if let Origin::Cell { instance, .. } = d.origin {
                own.insert(instance);
            }
            self.read_by(&d.value, (low - d.lsb, end - d.lsb), &mut front);
        }
        let (ends, mut cells) = self.ends(&mut front, stop);
        cells.append(&mut own);
        BitCone {
            bits: listed(ends),
            cells,
        }
    }

    /// Adds the bits that bits `low..end` of a value read to `front`.
    pub(crate) fn read_by(&self, n: &NodeRef, range: (u32, u32), front: &mut Front) {
        sources(n, range, &mut |s, a, b| {
            front.add(s, a, b.min(self.numbers.width(s)));
        });
    }

    /// Where the cone of the bits in `front` ends, and the black boxes in
    /// it.
    pub(crate) fn ends(
        &self,
        front: &mut Front,
        stop: &BTreeSet<SignalId>,
    ) -> (BTreeMap<SignalId, Ranges>, BTreeSet<InstanceId>) {
        let mut cells = BTreeSet::new();
        let mut ends: BTreeMap<SignalId, Ranges> = BTreeMap::new();
        while let Some((s, bits)) = front.next() {
            for (low, end) in bits.iter() {
                if stop.contains(&s) {
                    ends.entry(s).or_default().add(low, end);
                    continue;
                }
                let mut driven = Ranges::default();
                for (_, d, low, end) in self.drivers_in(s, low, end) {
                    driven.add(low, end);
                    if is_state(d) || d.origin == Origin::External {
                        ends.entry(s).or_default().add(low, end);
                    } else {
                        if let Origin::Cell { instance, .. } = d.origin {
                            cells.insert(instance);
                        }
                        self.read_by(&d.value, (low - d.lsb, end - d.lsb), front);
                    }
                }
                for (low, end) in driven.missing(low, end) {
                    ends.entry(s).or_default().add(low, end);
                }
            }
        }
        (ends, cells)
    }

    /// What the value of `sig` depends on through combinational logic.
    pub fn fan_in(&self, sig: SignalId) -> FanIn {
        let cone = self.fan_in_bits(SignalBits::all(sig), &BTreeSet::new());
        FanIn {
            signals: cone.bits.iter().map(|b| b.signal).collect(),
            cells: cone.cells,
        }
    }

    /// Bits of top-level outputs and of registers that some bits of a signal
    /// reach through combinational logic, bit by bit like
    /// [`Dataflow::fan_in_bits`]. A clock reaches the registers it loads.
    /// Every signal of `stop` is an end too.
    pub fn fan_out_bits(
        &self,
        design: &Design,
        of: SignalBits,
        stop: &BTreeSet<SignalId>,
    ) -> Vec<SignalBits> {
        self.roomy(|| self.reached_from(design, of, stop))
    }

    fn reached_from(
        &self,
        design: &Design,
        of: SignalBits,
        stop: &BTreeSet<SignalId>,
    ) -> Vec<SignalBits> {
        let mut ends: BTreeMap<SignalId, Ranges> = BTreeMap::new();
        let mut front = Front::default();
        let mut readers = Readers::default();
        let (low, end) = self.inside(of);
        front.add(of.signal, low, end);
        let mut first = true;
        while let Some((s, bits)) = front.next() {
            if !std::mem::take(&mut first) && stop.contains(&s) {
                let end = ends.entry(s).or_default();
                bits.iter().for_each(|(a, b)| end.add(a, b));
                continue;
            }
            for i in self.triggered(s, &bits) {
                let d = &self.drivers[i];
                let (low, end) = driven(d);
                ends.entry(d.signal).or_default().add(low, end);
            }
            for &i in readers.of(self, s, &bits).iter() {
                let d = &self.drivers[i as usize];
                let state = is_state(d);
                let shown = state || is_output(design, d.signal);
                for (a, b) in affected(&d.value, s, &bits).within(0, d.width.max(1)) {
                    let (low, end) = (d.lsb.saturating_add(a), d.lsb.saturating_add(b));
                    if shown {
                        ends.entry(d.signal).or_default().add(low, end);
                    }
                    if !state {
                        front.add(d.signal, low, end);
                    }
                }
            }
        }
        listed(ends)
    }

    /// Top-level outputs and registers that `sig` reaches through
    /// combinational logic.
    pub fn fan_out(&self, design: &Design, sig: SignalId) -> BTreeSet<SignalId> {
        let bits = self.fan_out_bits(design, SignalBits::all(sig), &BTreeSet::new());
        bits.iter().map(|b| b.signal).collect()
    }

    /// The drivers by which a value gets from `from` to `to`, first the one
    /// that reads `from` and last the one that drives `to`: a path with the
    /// fewest drivers, or `None` when there is none. It passes through
    /// registers and memories only when `registers` is set. Clocks are not
    /// part of a value.
    pub fn path(&self, from: SignalBits, to: SignalBits, registers: bool) -> Option<Vec<PathStep>> {
        self.roomy(|| self.shortest(from, to, registers))
    }

    fn shortest(&self, from: SignalBits, to: SignalBits, registers: bool) -> Option<Vec<PathStep>> {
        let (from_low, from_end) = self.inside(from);
        let mut steps: Vec<(PathStep, Option<usize>)> = Vec::new();
        let mut seen: BySignal<Ranges> = BySignal::default();
        let mut queue = VecDeque::new();
        let (low, end) = self.inside(to);
        for (driver, d, low, end) in self.drivers_in(to.signal, low, end) {
            let bits = SignalBits::new(d.signal, low, end - low);
            queue.push_back(steps.len());
            steps.push((PathStep { driver, bits }, None));
        }
        while let Some(at) = queue.pop_front() {
            let step = steps[at].0;
            let d = self.drivers.get(step.driver)?;
            let mut reads: BTreeMap<SignalId, Ranges> = BTreeMap::new();
            let range = (step.bits.lsb - d.lsb, step.bits.end() - d.lsb);
            sources(&d.value, range, &mut |s, a, b| {
                let end = b.min(self.numbers.width(s));
                reads.entry(s).or_default().add(a, end);
            });
            let found = reads
                .get(&from.signal)
                .is_some_and(|r| r.within(from_low, from_end).next().is_some());
            if found {
                let next = |i: &usize| steps[*i].1;
                let chain = std::iter::successors(Some(at), next);
                return Some(chain.map(|i| steps[i].0).collect());
            }
            for (s, bits) in reads {
                let seen = seen.entry(s).or_default();
                for (low, end) in bits.iter() {
                    for (low, end) in seen.missing(low, end) {
                        seen.add(low, end);
                        for (driver, d, low, end) in self.drivers_in(s, low, end) {
                            if registers || !is_state(d) {
                                let bits = SignalBits::new(s, low, end - low);
                                queue.push_back(steps.len());
                                steps.push((PathStep { driver, bits }, Some(at)));
                            }
                        }
                    }
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use verilox_const::LogicVec;
    use verilox_elab::internal;

    use super::*;

    /// `sources` and `affected` answer the same question from both sides.
    #[test]
    fn both_directions_agree() {
        let sig = |i| SignalId::new(internal::instance_at(0), i);
        let mut seed = 7u32;
        let mut next = move |n: u32| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) % n
        };
        fn build(
            next: &mut impl FnMut(u32) -> u32,
            depth: u32,
            sig: &impl Fn(usize) -> SignalId,
        ) -> NodeRef {
            let leaf = depth == 0 || next(5) == 0;
            if leaf {
                return NodeRef::from(Node::Signal {
                    signal: sig(next(2) as usize),
                    lsb: next(4),
                    width: 1 + next(4),
                });
            }
            let mut sub = || build(next, depth - 1, sig);
            let (a, b, c) = (sub(), sub(), sub());
            let ops = [
                "&", "|", "~^", "+", "-", "*", "==", "<<", ">>", ">>>", "{}", "f",
            ];
            let constant =
                |n| NodeRef::from(Node::Const(LogicVec::from_u64(3, u64::from(n), false)));
            let (width, signed) = (1 + next(10), next(2) == 0);
            NodeRef::from(match next(6) {
                0 => Node::Mux {
                    cond: a,
                    then_value: b,
                    else_value: c,
                    parallel: false,
                },
                1 => Node::Slice {
                    base: a,
                    lsb: next(4),
                    width: 1 + next(4),
                },
                2 => Node::Op {
                    op: ["<<", ">>", "~", "&"][next(4) as usize].into(),
                    args: vec![a, constant(next(5))],
                    width,
                    signed,
                },
                3 => Node::Op {
                    op: ["~", "&", "-", "!", "{3{}}"][next(5) as usize].into(),
                    args: vec![a],
                    width,
                    signed,
                },
                _ => Node::Op {
                    op: ops[next(ops.len() as u32) as usize].into(),
                    args: vec![a, b],
                    width,
                    signed,
                },
            })
        }
        let mut dependent = 0;
        for _ in 0..4000 {
            let n = build(&mut next, 3, &sig);
            for i in 0..2 {
                for from in 0..8 {
                    let mut bits = Ranges::default();
                    bits.add(from, from + 1);
                    let to = affected(&n, sig(i), &bits);
                    for bit in 0..12 {
                        let mut read = false;
                        sources(&n, (bit, bit + 1), &mut |s, a, b| {
                            read |= s == sig(i) && (a..b).contains(&from);
                        });
                        let reached = to.within(bit, bit + 1).next().is_some();
                        assert_eq!(read, reached, "bit {from} to bit {bit} of {n:?}");
                        dependent += usize::from(read);
                    }
                }
            }
        }
        assert!(dependent > 10_000);
    }
}
