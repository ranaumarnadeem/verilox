// SPDX-License-Identifier: Apache-2.0
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use verilox_elab::{Design, InstanceId, SignalId};

use crate::dataflow::{is_output, Dataflow, Driver, DriverKind, FanIn, Origin};
use crate::node::{is_replication, Node};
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

fn mapping(op: &str, args: &[Node]) -> Mapping {
    match (op, args) {
        ("{}", _) => Mapping::Concat,
        (_, [_]) if is_replication(op) => Mapping::Repeat,
        ("~" | "$signed" | "$unsigned", [_]) | ("&" | "|" | "^" | "~^", [_, _]) => Mapping::Same,
        ("+" | "-", [_] | [_, _]) | ("*", [_, _]) => Mapping::Below,
        ("<<" | "<<<" | ">>" | ">>>", [_, by]) => {
            let up = op.starts_with('<');
            let by = match by {
                Node::Const(v) => v.to_u64().and_then(|n| i64::try_from(n).ok()),
                _ => None,
            };
            match by {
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

/// Calls `f` with the bits of signals that bits `low..end` of `n` depend on.
pub(crate) fn sources(n: &Node, range: (u32, u32), f: &mut impl FnMut(SignalId, u32, u32)) {
    if let Node::Mux { .. } = n {
        return sources_of_choice(n, range, f);
    }
    let (low, end) = (range.0, range.1.min(n.width().unwrap_or(u32::MAX)));
    if low >= end {
        return;
    }
    match n {
        Node::Const(_) | Node::Hold => {}
        Node::Signal { signal, lsb, .. } => {
            f(*signal, lsb.saturating_add(low), lsb.saturating_add(end));
        }
        Node::Slice { base, lsb, .. } => {
            sources(base, (lsb.saturating_add(low), lsb.saturating_add(end)), f);
        }
        Node::Dynamic { signal, index, .. } => {
            f(*signal, ALL.0, ALL.1);
            sources(index, ALL, f);
        }
        Node::Select { base, index, .. } => {
            sources(base, ALL, f);
            sources(index, ALL, f);
        }
        Node::Mux { .. } => sources_of_choice(n, range, f),
        Node::Unknown(args) => args.iter().for_each(|a| sources(a, ALL, f)),
        Node::Op {
            op,
            args,
            width,
            signed,
        } => {
            let mut take = |args: &[Node], range: (u32, u32)| {
                for a in args {
                    sources(a, in_operand(range, a.width(), *signed), f);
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

/// [`sources`] of a chain of conditions, whose width is that of the widest
/// branch still open. Asking every step for its width would take the square
/// of the length.
fn sources_of_choice(n: &Node, range: (u32, u32), f: &mut impl FnMut(SignalId, u32, u32)) {
    let mut steps = Vec::new();
    let mut last = n;
    while let Node::Mux {
        cond,
        then_value,
        else_value,
        ..
    } = last
    {
        steps.push((cond, then_value, None));
        last = else_value;
    }
    let mut width = last.width();
    for (_, value, open) in steps.iter_mut().rev() {
        width = value.width().zip(width).map(|(a, b)| a.max(b));
        *open = width;
    }
    for (cond, value, open) in steps {
        if range.0 < range.1.min(open.unwrap_or(u32::MAX)) {
            sources(cond, ALL, f);
            sources(value, range, f);
        }
    }
    sources(last, range, f);
}

/// The bits of `n` that depend on `bits` of `signal`.
pub(crate) fn affected(n: &Node, signal: SignalId, bits: &Ranges) -> Ranges {
    let mut out = Ranges::default();
    let mut n = n;
    while let Node::Mux {
        cond,
        then_value,
        else_value,
        ..
    } = n
    {
        if !affected(cond, signal, bits).is_empty() {
            out.add(0, n.width().unwrap_or(u32::MAX));
            return out;
        }
        let then = affected(then_value, signal, bits);
        then.iter().for_each(|(a, b)| out.add(a, b));
        n = else_value;
    }
    let all = reached(n, signal, bits);
    for (low, end) in all.within(0, n.width().unwrap_or(u32::MAX)) {
        out.add(low, end);
    }
    out
}

/// [`affected`], with bits above the highest one of `n`.
fn reached(n: &Node, signal: SignalId, bits: &Ranges) -> Ranges {
    let mut out = Ranges::default();
    let of = |n: &Node| affected(n, signal, bits);
    let any = |args: &[Node]| args.iter().any(|a| !of(a).is_empty());
    let cut = |out: &mut Ranges, from: &Ranges, lsb: u32, width: u32| {
        let parts = from.within(lsb, lsb.saturating_add(width));
        parts.for_each(|(a, b)| out.add(a - lsb, b - lsb));
    };
    match n {
        Node::Const(_) | Node::Hold => {}
        Node::Signal {
            signal: s,
            lsb,
            width,
        } => {
            if *s == signal {
                cut(&mut out, bits, *lsb, *width);
            }
        }
        Node::Slice { base, lsb, width } => cut(&mut out, &of(base), *lsb, *width),
        Node::Dynamic {
            signal: s, index, ..
        } => {
            if *s == signal || !of(index).is_empty() {
                out.add(ALL.0, ALL.1);
            }
        }
        Node::Select { base, index, .. } => {
            if !of(base).is_empty() || !of(index).is_empty() {
                out.add(ALL.0, ALL.1);
            }
        }
        Node::Mux { .. } => return of(n),
        Node::Unknown(args) => {
            if any(args) {
                out.add(ALL.0, ALL.1);
            }
        }
        Node::Op {
            op,
            args,
            width,
            signed,
        } => {
            let extended = |a: &Node| {
                let mut bits = of(a);
                if let Some(top) = a.width().and_then(|w| w.checked_sub(1)) {
                    if *signed && bits.within(top, top + 1).next().is_some() {
                        bits.add(top, u32::MAX);
                    }
                }
                bits
            };
            match mapping(op, args) {
                Mapping::Same => {
                    for a in args {
                        extended(a).iter().for_each(|(a, b)| out.add(a, b));
                    }
                }
                Mapping::Below => {
                    for a in args {
                        let low = of(a).iter().next();
                        low.into_iter().for_each(|(a, _)| out.add(a, u32::MAX));
                    }
                }
                Mapping::Mixed => {
                    if any(args) {
                        out.add(ALL.0, ALL.1);
                    }
                }
                Mapping::Shift(by) => {
                    let sign = op == ">>>" && *signed;
                    let above = if sign { u32::MAX } else { *width };
                    for (a, b) in extended(&args[0]).within(0, above) {
                        out.add(moved(a, by), moved(b, by));
                    }
                }
                Mapping::Move { up } => {
                    if any(&args[1..]) {
                        out.add(ALL.0, ALL.1);
                    }
                    for (a, b) in extended(&args[0]).iter() {
                        let (low, end) = if up { (a, u32::MAX) } else { (0, b) };
                        out.add(low, end);
                    }
                }
                Mapping::Repeat => {
                    let step = args[0].width().unwrap_or(u32::MAX).max(1);
                    for (a, b) in of(&args[0]).iter() {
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
                            if any(&args[..=i]) {
                                out.add(at, u32::MAX);
                            }
                            break;
                        };
                        for (a, b) in of(a).within(0, w) {
                            out.add(at.saturating_add(a), at.saturating_add(b));
                        }
                        at = at.saturating_add(w);
                    }
                }
            }
        }
    }
    out
}

/// Bits still to visit and bits already visited.
#[derive(Default)]
pub(crate) struct Front {
    waiting: BTreeMap<SignalId, Ranges>,
    pub seen: HashMap<SignalId, Ranges>,
}

impl Front {
    pub fn add(&mut self, signal: SignalId, low: u32, end: u32) {
        let seen = self.seen.entry(signal).or_default();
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
    visits: HashMap<SignalId, usize>,
    by_bit: HashMap<SignalId, Reads>,
}

/// Bits `low..end` of a signal that a driver reads, by the lowest, and how
/// many the widest has.
struct Reads {
    of: Vec<(u32, u32, usize)>,
    widest: u32,
}

impl Readers {
    /// Indexes of drivers that may depend on `bits`.
    pub fn of(&mut self, df: &Dataflow, signal: SignalId, bits: &Ranges) -> Vec<usize> {
        const FEW: usize = 8;
        let all = df.reader_indexes(signal);
        let visits = self.visits.entry(signal).or_default();
        *visits += 1;
        if *visits < FEW || all.len() < FEW {
            return all.to_vec();
        }
        let reads = self.by_bit.entry(signal).or_insert_with(|| {
            let mut reads = Vec::new();
            for &i in all {
                let mut read = Ranges::default();
                df.drivers[i].value.visit(&mut |n| match n {
                    Node::Signal {
                        signal: s,
                        lsb,
                        width,
                    } if *s == signal => read.add(*lsb, lsb.saturating_add(*width)),
                    Node::Dynamic { signal: s, .. } if *s == signal => read.add(ALL.0, ALL.1),
                    _ => {}
                });
                reads.extend(read.iter().map(|(low, end)| (low, end, i)));
            }
            reads.sort_unstable();
            let widest = reads.iter().map(|r| r.1 - r.0).max().unwrap_or(0);
            Reads { of: reads, widest }
        });
        let mut out = BTreeSet::new();
        for (low, end) in bits.iter() {
            let first = reads
                .of
                .partition_point(|r| r.0.saturating_add(reads.widest) <= low);
            let near = reads.of[first..].iter().take_while(|r| r.0 < end);
            out.extend(near.filter(|r| r.1 > low).map(|r| r.2));
        }
        out.into_iter().collect()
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
        let bits = move |i: usize| {
            let d = self.drivers.get(i)?;
            let (first, last) = driven(d);
            let (low, end) = (low.max(first), end.min(last));
            (low < end && d.kind != DriverKind::Initial).then_some((i, d, low, end))
        };
        self.indexes_of(signal).iter().filter_map(move |&i| bits(i))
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
    pub(crate) fn read_by(&self, n: &Node, range: (u32, u32), front: &mut Front) {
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
            for i in readers.of(self, s, &bits) {
                let d = &self.drivers[i];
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
        let mut seen: HashMap<SignalId, Ranges> = HashMap::new();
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
        ) -> Node {
            let leaf = depth == 0 || next(5) == 0;
            if leaf {
                return Node::Signal {
                    signal: sig(next(2) as usize),
                    lsb: next(4),
                    width: 1 + next(4),
                };
            }
            let mut sub = || Box::new(build(next, depth - 1, sig));
            let (a, b, c) = (sub(), sub(), sub());
            let ops = [
                "&", "|", "~^", "+", "-", "*", "==", "<<", ">>", ">>>", "{}", "f",
            ];
            let constant = |n| Node::Const(LogicVec::from_u64(3, u64::from(n), false));
            let (width, signed) = (1 + next(10), next(2) == 0);
            match next(6) {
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
                    args: vec![*a, constant(next(5))],
                    width,
                    signed,
                },
                3 => Node::Op {
                    op: ["~", "&", "-", "!", "{3{}}"][next(5) as usize].into(),
                    args: vec![*a],
                    width,
                    signed,
                },
                _ => Node::Op {
                    op: ops[next(ops.len() as u32) as usize].into(),
                    args: vec![*a, *b],
                    width,
                    signed,
                },
            }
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
