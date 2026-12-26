// SPDX-License-Identifier: Apache-2.0
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use verilox_elab::ir::Edge;
use verilox_elab::{Design, SignalId};

use crate::clock::Clock;
use crate::cone::{affected, driven, is_state, listed, Front, Readers};
use crate::dataflow::{is_output, Dataflow, DriverKind, Register, Reset};
use crate::follow::{bit_of, End, Term};
use crate::node::{BySignal, Node, NodeRef};
use crate::ranges::Ranges;
use crate::select::SignalBits;

/// Registers and memories that the same clock loads. A clock that a register
/// makes, such as a divided one, belongs to the domain of that register, and
/// a gated clock to the domain of the clock it gates.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct ClockDomain {
    /// The bits the clock comes from: one, or more when logic such as a
    /// multiplexer joins several clocks or when they were given as the same.
    pub clocks: Vec<SignalBits>,
    /// Indexes in [`Dataflow::registers`].
    pub registers: Vec<usize>,
    /// Memories that it writes.
    pub memories: Vec<SignalId>,
}

/// What crosses from one clock domain to another.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum CrossingKind {
    /// The value a register or memory loads, or what decides whether it
    /// loads.
    Data,
    /// An asynchronous reset.
    Reset,
}

impl CrossingKind {
    /// `data` or `reset`.
    pub fn as_str(self) -> &'static str {
        match self {
            CrossingKind::Data => "data",
            CrossingKind::Reset => "reset",
        }
    }
}

/// What keeps a crossing from upsetting the receiving domain.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Protection {
    /// Nothing that the analysis knows.
    None,
    /// Each bit goes straight from one register to another whose only use is
    /// to load the next one. Bits that are synchronized side by side can
    /// still arrive one cycle apart.
    Synchronizer,
    /// The value is only loaded under conditions that registers of the
    /// receiving domain make, which have to hold it off while it changes.
    Enable,
}

impl Protection {
    /// `none`, `synchronizer` or `enable`.
    pub fn as_str(self) -> &'static str {
        match self {
            Protection::None => "none",
            Protection::Synchronizer => "synchronizer",
            Protection::Enable => "enable",
        }
    }
}

/// Bits of one clock domain that registers of another one read.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Crossing {
    /// What crosses.
    pub kind: CrossingKind,
    /// Registers and memories it comes from.
    pub from: Vec<SignalBits>,
    /// Registers or the memory it reaches: those of one driver, or all that
    /// share a reset.
    pub to: Vec<SignalBits>,
    /// Clocks of the domain it comes from.
    pub from_clocks: Vec<SignalBits>,
    /// Clocks of the domain it reaches.
    pub to_clocks: Vec<SignalBits>,
    /// How it is protected.
    pub protection: Protection,
}

type Bits = BTreeSet<(SignalId, u32)>;

fn as_bits(bits: &Bits) -> Vec<SignalBits> {
    let one = |&(s, b): &(SignalId, u32)| SignalBits::new(s, b, 1);
    bits.iter().map(one).collect()
}

/// The domain of every register and of every write port of a memory.
struct Domains {
    clocks: Vec<Bits>,
    registers: Vec<Option<usize>>,
    ports: Vec<Vec<Option<usize>>>,
}

/// Finds the bits that clocks come from.
struct Clocks<'a> {
    df: &'a Dataflow,
    /// Clock of each register by its driver.
    of_driver: HashMap<usize, &'a Clock>,
    /// Bits that clock something directly.
    direct: Bits,
    /// How many different clocks depend on a bit.
    shared: HashMap<(SignalId, u32), usize>,
    found: HashMap<(SignalId, u32), Bits>,
    /// Bits that are one clock; no bit is in two of them.
    same: Vec<Bits>,
}

/// What a clock is made of.
enum Made {
    /// One bit that is no combinational logic.
    Of(SignalId, u32),
    /// Every bit that logic depends on.
    From(Bits),
    /// It never changes.
    Fixed,
}

/// A chain of registers that clock one another is followed this far.
const RIPPLE: usize = 256;

impl<'a> Clocks<'a> {
    /// Takes the clocks behind each group of `same` as one clock.
    fn join(&mut self, same: &[Vec<SignalBits>]) {
        for group in same {
            let mut all = Bits::new();
            for bits in group {
                let (low, end) = self.df.inside(*bits);
                for lsb in low..end {
                    let bit = Node::Signal {
                        signal: bits.signal,
                        lsb,
                        width: 1,
                    };
                    let clock = Clock {
                        value: bit.into(),
                        edge: Edge::Pos,
                    };
                    all.extend(self.sources(&clock, 0));
                }
            }
            self.same.retain(|other| {
                let apart = other.is_disjoint(&all);
                if !apart {
                    all.extend(other);
                }
                apart
            });
            self.same.push(all);
        }
    }

    /// The clock bits behind `clock`, with those that are the same clock.
    fn domain(&mut self, clock: &Clock) -> Bits {
        let mut bits = self.sources(clock, 0);
        for group in &self.same {
            if !group.is_disjoint(&bits) {
                bits.extend(group);
            }
        }
        bits
    }

    fn made(&self, clock: &Clock) -> Made {
        let mut front = Front::default();
        match bit_of(&clock.value, 0) {
            Term::Const(_) => return Made::Fixed,
            Term::Copy { signal, bit, .. } => {
                let root = self.df.root(signal, bit);
                match root.end {
                    End::Const(_) => return Made::Fixed,
                    End::Input | End::State(_) | End::Open => {
                        return Made::Of(root.signal, root.bit)
                    }
                    End::Logic | End::Latch(_) => {
                        front.add(root.signal, root.bit, root.bit.saturating_add(1));
                    }
                }
            }
            Term::Logic => self.df.read_by(&clock.value, (0, 1), &mut front),
        }
        let (ends, _) = self.df.ends(&mut front, &BTreeSet::new());
        let bits = ends.iter().flat_map(|(s, r)| {
            let each = r.iter().flat_map(|(a, b)| a..b);
            each.map(|b| (*s, b))
        });
        Made::From(bits.collect())
    }

    /// The bits that `clock` comes from, past the registers that make it.
    fn sources(&mut self, clock: &Clock, depth: usize) -> Bits {
        let bits: Bits = match self.made(clock) {
            Made::Fixed => return Bits::new(),
            Made::Of(s, b) => [(s, b)].into(),
            Made::From(ends) => {
                let direct: Bits = ends.intersection(&self.direct).copied().collect();
                if direct.is_empty() {
                    let uses = |b: &(SignalId, u32)| self.shared.get(b).copied().unwrap_or(0);
                    let most = ends.iter().map(uses).max();
                    ends.iter()
                        .filter(|b| Some(uses(b)) == most)
                        .copied()
                        .collect()
                } else {
                    direct
                }
            }
        };
        bits.into_iter()
            .flat_map(|b| self.origin(b, depth))
            .collect()
    }

    /// The clock bits behind a bit that a register makes.
    fn origin(&mut self, bit: (SignalId, u32), depth: usize) -> Bits {
        if let Some(found) = self.found.get(&bit) {
            return found.clone();
        }
        let itself: Bits = [bit].into();
        let End::State(driver) = self.df.root(bit.0, bit.1).end else {
            return itself;
        };
        let Some(&clock) = self.of_driver.get(&driver).filter(|_| depth < RIPPLE) else {
            return itself;
        };
        // Stands for the bit while registers that clock each other are
        // followed.
        self.found.insert(bit, itself.clone());
        let mut out = self.sources(clock, depth + 1);
        if out.is_empty() {
            out = itself;
        }
        self.found.insert(bit, out.clone());
        out
    }
}

fn domains(df: &Dataflow, same: &[Vec<SignalBits>]) -> Domains {
    let port_clocks = df.memories.iter().flat_map(|m| &m.writes);
    let all: Vec<&Clock> = df
        .registers
        .iter()
        .filter_map(|r| r.clock.as_ref())
        .chain(port_clocks.filter_map(|w| w.clock.as_ref()))
        .collect();
    let mut clocks = Clocks {
        df,
        of_driver: df
            .registers
            .iter()
            .filter_map(|r| Some((r.driver, r.clock.as_ref()?)))
            .collect(),
        direct: Bits::new(),
        shared: HashMap::new(),
        found: HashMap::new(),
        same: Vec::new(),
    };
    let mut seen: HashMap<(SignalId, u32), ()> = HashMap::new();
    for c in &all {
        if c.signal().is_some_and(|b| seen.insert(b, ()).is_some()) {
            continue;
        }
        match clocks.made(c) {
            Made::Of(s, b) => {
                clocks.direct.insert((s, b));
            }
            Made::From(ends) => {
                for b in ends {
                    *clocks.shared.entry(b).or_default() += 1;
                }
            }
            Made::Fixed => {}
        }
    }
    clocks.join(same);
    let mut numbers: BTreeMap<Bits, usize> = BTreeMap::new();
    let mut by_bit: HashMap<(SignalId, u32), Option<usize>> = HashMap::new();
    let mut number = |c: Option<&Clock>| {
        let c = c?;
        if let Some(n) = c.signal().and_then(|b| by_bit.get(&b)) {
            return *n;
        }
        let bits = clocks.domain(c);
        let next = numbers.len();
        let n = (!bits.is_empty()).then(|| *numbers.entry(bits).or_insert(next));
        by_bit.extend(c.signal().map(|b| (b, n)));
        n
    };
    let registers = df.registers.iter().map(|r| number(r.clock.as_ref()));
    let registers = registers.collect();
    let ports = df.memories.iter().map(|m| {
        let clocks = m.writes.iter().map(|w| w.clock.as_ref());
        clocks.map(&mut number).collect()
    });
    let ports = ports.collect();
    let mut clocks = vec![Bits::new(); numbers.len()];
    for (bits, n) in numbers {
        clocks[n] = bits;
    }
    Domains {
        clocks,
        registers,
        ports,
    }
}

/// Everything that the registers and memories of one domain reach through
/// combinational logic.
struct Reach {
    seen: BySignal<Ranges>,
    loaded: BTreeSet<usize>,
}

impl Reach {
    /// What the bits of `front` reach, inside `cone` when there is one.
    fn new(df: &Dataflow, mut front: Front, cone: Option<&BySignal<Ranges>>) -> Reach {
        let mut loaded = BTreeSet::new();
        let mut readers = Readers::default();
        while let Some((s, bits)) = front.next() {
            for &i in readers.of(df, s, &bits).iter() {
                let Some(d) = df.drivers.get(i) else { continue };
                if is_state(d) {
                    loaded.insert(i);
                    continue;
                }
                for (a, b) in affected(&d.value, s, &bits).within(0, d.width.max(1)) {
                    let (low, end) = (d.lsb.saturating_add(a), d.lsb.saturating_add(b));
                    match cone {
                        None => front.add(d.signal, low, end),
                        Some(cone) => {
                            let inside = cone.get(&d.signal).into_iter();
                            let inside = inside.flat_map(|c| c.within(low, end));
                            inside.for_each(|(low, end)| front.add(d.signal, low, end));
                        }
                    }
                }
            }
        }
        Reach {
            seen: front.seen,
            loaded,
        }
    }

    /// The bits of `n` that it reaches.
    fn of(&self, n: &NodeRef) -> Ranges {
        let mut out = Ranges::default();
        for s in n.signals() {
            if let Some(bits) = self.seen.get(&s) {
                let to = affected(n, s, bits);
                to.iter().for_each(|(a, b)| out.add(a, b));
            }
        }
        out
    }

    fn any<'a>(&self, nodes: impl IntoIterator<Item = &'a NodeRef>) -> bool {
        nodes.into_iter().any(|n| !self.of(n).is_empty())
    }

    /// The registers and memories of the domain that `nodes` depend on.
    fn behind<'a>(
        &self,
        df: &Dataflow,
        nodes: impl IntoIterator<Item = &'a NodeRef>,
    ) -> Vec<SignalBits> {
        let mut front = Front::default();
        for n in nodes {
            df.read_by(n, (0, u32::MAX), &mut front);
        }
        let mut ends: BTreeMap<SignalId, Ranges> = BTreeMap::new();
        while let Some((s, bits)) = front.next() {
            let Some(seen) = self.seen.get(&s) else {
                continue;
            };
            for (low, end) in bits.iter() {
                let inside: Vec<(u32, u32)> = seen.within(low, end).collect();
                for (low, end) in inside {
                    for (_, d, low, end) in df.drivers_in(s, low, end) {
                        if is_state(d) {
                            ends.entry(s).or_default().add(low, end);
                        } else {
                            df.read_by(&d.value, (low - d.lsb, end - d.lsb), &mut front);
                        }
                    }
                }
            }
        }
        listed(ends)
    }
}

/// What decides whether and with what a register is loaded, apart from the
/// data and the asynchronous reset.
fn controls(r: &Register) -> impl Iterator<Item = &NodeRef> {
    r.enables.iter().chain(r.sync_reset.iter().map(|s| &s.when))
}

struct Finder<'a> {
    df: &'a Dataflow,
    design: &'a Design,
    domains: Domains,
    /// Register of each driver.
    register: HashMap<usize, usize>,
    /// Whether the registers behind some bits are all in a domain.
    made_in: RefCell<HashMap<(usize, Vec<SignalBits>), bool>>,
}

impl Finder<'_> {
    fn domain(&self, driver: usize) -> Option<usize> {
        self.domains.registers[*self.register.get(&driver)?]
    }

    /// Whether registers of `domain` make `conds`, and none of another one.
    fn made_by(&self, domain: usize, conds: &[NodeRef]) -> bool {
        let mut front = Front::default();
        for c in conds {
            self.df.read_by(c, (0, u32::MAX), &mut front);
        }
        let read = front.seen.iter().map(|(s, r)| (*s, r.clone()));
        let key = (domain, listed(read.collect()));
        if let Some(known) = self.made_in.borrow().get(&key) {
            return *known;
        }
        let (ends, _) = self.df.ends(&mut front, &BTreeSet::new());
        let mut found = BTreeSet::new();
        for (s, bits) in &ends {
            for (low, end) in bits.iter() {
                for (i, d, ..) in self.df.drivers_in(*s, low, end) {
                    if d.kind == DriverKind::Memory {
                        let memory = self.df.memories.iter().position(|m| m.signal == *s);
                        found.extend(memory.iter().flat_map(|m| &self.domains.ports[*m]));
                    } else if is_state(d) {
                        found.insert(self.domain(i));
                    }
                }
            }
        }
        let made = found.len() == 1 && found.contains(&Some(domain));
        self.made_in.borrow_mut().insert(key, made);
        made
    }

    /// The bit that a condition copies and whether it is inverted.
    fn copied(&self, n: &NodeRef) -> Option<(SignalId, u32, bool)> {
        let Term::Copy {
            signal,
            bit,
            inverted,
        } = bit_of(n, 0)
        else {
            return None;
        };
        let root = self.df.root(signal, bit);
        Some((root.signal, root.bit, root.inverted != inverted))
    }

    /// Whether the only use of a bit is that registers of `domain` load it
    /// as it is.
    fn only_loaded(&self, signal: SignalId, bit: u32, domain: usize) -> bool {
        let mut waiting = vec![(signal, bit)];
        let mut loads = 0;
        let mut steps = 0;
        while let Some((signal, bit)) = waiting.pop() {
            steps += 1;
            let mut one = Ranges::default();
            one.add(bit, bit.saturating_add(1));
            let clocks = !self.df.triggered(signal, &one).is_empty();
            if steps > self.df.drivers.len() || clocks || is_output(self.design, signal) {
                return false;
            }
            let same = |t: Term| matches!(t, Term::Copy { signal: s, bit: b, .. } if (s, b) == (signal, bit));
            for &i in self.df.reader_indexes(signal) {
                let Some(d) = self.df.drivers.get(i) else {
                    continue;
                };
                let to = affected(&d.value, signal, &one);
                if to.within(0, d.width).next().is_none() {
                    continue;
                }
                let value = if is_state(d) {
                    let Some(r) = self.register.get(&i).map(|r| &self.df.registers[*r]) else {
                        return false;
                    };
                    let reset = r.async_resets().map(|a| &a.when);
                    let mut others = controls(r).chain(reset);
                    let read = others.any(|n| !affected(n, signal, &one).is_empty());
                    if self.domain(i) != Some(domain) || !r.enables.is_empty() || read {
                        return false;
                    }
                    loads += 1;
                    &r.next
                } else {
                    &d.value
                };
                for (a, b) in affected(value, signal, &one).within(0, d.width) {
                    for at in a..b {
                        if !same(bit_of(value, at)) {
                            return false;
                        }
                        if !is_state(d) {
                            waiting.push((d.signal, d.lsb.saturating_add(at)));
                        }
                    }
                }
            }
        }
        loads > 0
    }

    /// Whether bit `at` of the value of `r` is a plain copy of a register of
    /// domain `from`, and the bit it loads is used only by the next register.
    fn synchronized(&self, r: &Register, at: u32, from: usize, to: usize) -> bool {
        let d = &self.df.drivers[r.driver];
        let Term::Copy { signal, bit, .. } = bit_of(&r.next, at) else {
            return false;
        };
        let End::State(source) = self.df.root(signal, bit).end else {
            return false;
        };
        self.domain(source) == Some(from)
            && self.only_loaded(d.signal, d.lsb.saturating_add(at), to)
    }

    /// Whether `r` is part of a chain of registers that shifts a constant in
    /// when their common reset ends, which makes that end synchronous.
    fn releases(&self, r: &Register, reset: &Reset, domain: usize) -> bool {
        let width = self.df.drivers[r.driver].width;
        let bit = self.copied(&reset.when);
        let same = |other: &Reset| {
            other.when == reset.when || bit.is_some() && self.copied(&other.when) == bit
        };
        (0..width).all(|at| {
            let (mut r, mut at) = (r, at);
            for _ in 0..RIPPLE {
                if !r.async_resets().any(same) || controls(r).next().is_some() {
                    return false;
                }
                let (signal, bit) = match bit_of(&r.next, at) {
                    Term::Const(_) => return true,
                    Term::Copy { signal, bit, .. } => (signal, bit),
                    Term::Logic => return false,
                };
                let root = self.df.root(signal, bit);
                let End::State(driver) = root.end else {
                    return matches!(root.end, End::Const(_));
                };
                let next = self.register.get(&driver);
                let Some(next) = next.filter(|_| self.domain(driver) == Some(domain)) else {
                    return false;
                };
                r = &self.df.registers[*next];
                at = root.bit - self.df.drivers[driver].lsb;
            }
            false
        })
    }

    /// Everything that registers and memories outside a domain read.
    fn read_outside(&self, domain: usize) -> BySignal<Ranges> {
        let mut front = Front::default();
        let mut read = |n: &NodeRef| self.df.read_by(n, (0, u32::MAX), &mut front);
        for (r, other) in self.df.registers.iter().zip(&self.domains.registers) {
            if other.is_some_and(|d| d != domain) {
                controls(r).for_each(&mut read);
                r.async_resets().for_each(|a| read(&a.when));
                read(&r.next);
            }
        }
        for (m, ports) in self.df.memories.iter().zip(&self.domains.ports) {
            for (w, other) in m.writes.iter().zip(ports) {
                if other.is_some_and(|d| d != domain) {
                    w.enables.iter().for_each(&mut read);
                    read(&w.address);
                    read(&w.data);
                }
            }
        }
        self.df.ends(&mut front, &BTreeSet::new());
        front.seen
    }

    fn crossings_from(&self, from: usize, out: &mut Vec<Crossing>) {
        let mut front = Front::default();
        let (mut inside, mut outside) = (0, 0);
        for (r, domain) in self.df.registers.iter().zip(&self.domains.registers) {
            if *domain == Some(from) {
                let d = &self.df.drivers[r.driver];
                let (low, end) = driven(d);
                front.add(d.signal, low, end);
                inside += 1;
            } else {
                outside += usize::from(domain.is_some());
            }
        }
        for (m, ports) in self.df.memories.iter().zip(&self.domains.ports) {
            if ports.contains(&Some(from)) {
                front.add(m.signal, 0, self.df.numbers.width(m.signal));
            }
        }
        // Most of the design is not worth walking for a few registers.
        let cone = (inside > outside).then(|| self.read_outside(from));
        let reach = Reach::new(self.df, front, cone.as_ref());
        let mut add = |kind, from_bits, to_bits, to: usize, protection| {
            out.push(Crossing {
                kind,
                from: from_bits,
                to: to_bits,
                from_clocks: as_bits(&self.domains.clocks[from]),
                to_clocks: as_bits(&self.domains.clocks[to]),
                protection,
            });
        };
        type Shared = (usize, Protection, Vec<SignalBits>);
        let mut resets: BTreeMap<Shared, Vec<SignalBits>> = BTreeMap::new();
        for &i in &reach.loaded {
            let Some(&r) = self.register.get(&i) else {
                continue;
            };
            let Some(to) = self.domains.registers[r].filter(|to| *to != from) else {
                continue;
            };
            let (r, d) = (&self.df.registers[r], &self.df.drivers[i]);
            for reset in r.async_resets().filter(|a| reach.any([&a.when])) {
                let protection = match self.releases(r, reset, to) {
                    true => Protection::Synchronizer,
                    false => Protection::None,
                };
                let key = (to, protection, reach.behind(self.df, [&reset.when]));
                let bits = SignalBits::new(d.signal, d.lsb, d.width);
                resets.entry(key).or_default().push(bits);
            }
            let mut data = Ranges::default();
            for (a, b) in reach.of(&r.next).within(0, d.width) {
                data.add(a, b);
            }
            let control = reach.any(controls(r));
            if data.is_empty() && !control {
                continue;
            }
            let mut each = data.iter().flat_map(|(a, b)| a..b);
            let protection = if control {
                Protection::None
            } else if self.made_by(to, &r.enables) {
                Protection::Enable
            } else if each.all(|at| self.synchronized(r, at, from, to)) {
                Protection::Synchronizer
            } else {
                Protection::None
            };
            let bits = match control {
                true => vec![SignalBits::new(d.signal, d.lsb, d.width)],
                false => data
                    .iter()
                    .map(|(a, b)| SignalBits::new(d.signal, d.lsb.saturating_add(a), b - a))
                    .collect(),
            };
            let behind = reach.behind(self.df, controls(r).chain([&r.next]));
            add(CrossingKind::Data, behind, bits, to, protection);
        }
        for (m, ports) in self.df.memories.iter().zip(&self.domains.ports) {
            for (w, to) in m.writes.iter().zip(ports) {
                let Some(to) = to.filter(|to| *to != from) else {
                    continue;
                };
                let control = reach.any(w.enables.iter().chain([&w.address]));
                if !control && !reach.any([&w.data]) {
                    continue;
                }
                let protection = match !control && self.made_by(to, &w.enables) {
                    true => Protection::Enable,
                    false => Protection::None,
                };
                let all = w.enables.iter().chain([&w.address, &w.data]);
                let bits = SignalBits::new(m.signal, 0, self.df.numbers.width(m.signal));
                add(
                    CrossingKind::Data,
                    reach.behind(self.df, all),
                    vec![bits],
                    to,
                    protection,
                );
            }
        }
        for ((to, protection, behind), bits) in resets {
            add(CrossingKind::Reset, behind, bits, to, protection);
        }
    }
}

impl Dataflow {
    /// The clock domains of the design. A register without a clock of its
    /// own, or with one that never changes, is in none. The clocks of each
    /// group in `same` count as one, such as two inputs that the same clock
    /// drives. A gated or selected clock stands for every clock it is made
    /// of.
    pub fn clock_domains(&self, same: &[Vec<SignalBits>]) -> Vec<ClockDomain> {
        let found = self.roomy(|| domains(self, same));
        let mut out: Vec<ClockDomain> = found
            .clocks
            .iter()
            .map(|bits| ClockDomain {
                clocks: as_bits(bits),
                registers: Vec::new(),
                memories: Vec::new(),
            })
            .collect();
        for (i, domain) in found.registers.iter().enumerate() {
            if let Some(n) = domain {
                out[*n].registers.push(i);
            }
        }
        for (m, ports) in self.memories.iter().zip(&found.ports) {
            let domains: BTreeSet<usize> = ports.iter().flatten().copied().collect();
            for n in domains {
                out[n].memories.push(m.signal);
            }
        }
        out.sort_by(|a, b| a.clocks.cmp(&b.clocks));
        out
    }

    /// Everything that gets from the registers of one clock domain to those
    /// of another through combinational logic. Top-level inputs, latches and
    /// black boxes have no known clock and are left out. The clocks of each
    /// group in `same` count as one, as in [`Dataflow::clock_domains`].
    pub fn clock_crossings(&self, design: &Design, same: &[Vec<SignalBits>]) -> Vec<Crossing> {
        self.roomy(|| self.crossings(design, same))
    }

    fn crossings(&self, design: &Design, same: &[Vec<SignalBits>]) -> Vec<Crossing> {
        let domains = domains(self, same);
        let mut out = Vec::new();
        if domains.clocks.len() < 2 {
            return out;
        }
        let register = self.registers.iter().enumerate();
        let finder = Finder {
            df: self,
            design,
            register: register.map(|(i, r)| (r.driver, i)).collect(),
            made_in: RefCell::default(),
            domains,
        };
        for from in 0..finder.domains.clocks.len() {
            finder.crossings_from(from, &mut out);
        }
        out
    }
}
