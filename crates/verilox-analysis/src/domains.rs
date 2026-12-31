// SPDX-License-Identifier: Apache-2.0
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use verilox_elab::{Design, SignalId};

use crate::clock::Clock;
use crate::cone::{affected, driven, is_state, listed, Front, Readers};
use crate::dataflow::{is_output, Dataflow, DriverKind, Register, Reset};
use crate::follow::{bit_of, End, Term};
use crate::gating::{one_bit, Bit, Bits, Gating, Part};
use crate::node::{BySignal, Node, NodeRef};
use crate::ranges::Ranges;
use crate::select::SignalBits;
use crate::stored::Registers;

/// Registers and memories that the same clock loads. A clock that a register
/// makes, such as a divided one, belongs to the domain of that register, and
/// a gated clock to the domain of the clock it gates. In `a & b` that is the
/// bit that clocks something itself or was named as a clock, then the one in
/// the most clocks, or both.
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
    /// loads, which includes what gates or selects its clock.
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
    /// to load the next one.
    Synchronizer,
    /// Each bit has a synchronizer, but several bits of the same signal, or
    /// registers that make each other's next value and that one register
    /// loads, cross and are not seen to hold a number in Gray code: those
    /// that change together can arrive a cycle apart.
    Skewed,
    /// The value is only loaded under conditions that registers of the
    /// receiving domain make, which have to hold it off while it changes.
    Enable,
}

impl Protection {
    /// `none`, `synchronizer`, `skewed` or `enable`.
    pub fn as_str(self) -> &'static str {
        match self {
            Protection::None => "none",
            Protection::Synchronizer => "synchronizer",
            Protection::Skewed => "skewed",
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
    /// share a reset or a gated or selected clock.
    pub to: Vec<SignalBits>,
    /// Clocks of the domain it comes from.
    pub from_clocks: Vec<SignalBits>,
    /// Clocks of the domain it reaches.
    pub to_clocks: Vec<SignalBits>,
    /// How it is protected.
    pub protection: Protection,
}

fn as_bits(bits: &Bits) -> Vec<SignalBits> {
    let one = |&(s, b): &Bit| SignalBits::new(s, b, 1);
    bits.iter().map(one).collect()
}

/// The domain of every register and of every write port of a memory.
struct Domains {
    clocks: Vec<Bits>,
    registers: Vec<Option<usize>>,
    ports: Vec<Vec<Option<usize>>>,
    gated: Vec<Gated>,
}

/// What a clock loads that is gated or selected.
struct Gated {
    domain: usize,
    registers: Vec<usize>,
    /// Positions in [`Dataflow::memories`].
    memories: Vec<usize>,
    /// What gates or selects it, each with the clocks it does that to.
    controls: Vec<(Vec<Part>, Bits)>,
}

/// Finds the domains of clocks.
struct Clocks<'a> {
    df: &'a Dataflow,
    gating: Gating<'a>,
    found: HashMap<Bit, Bits>,
    /// Bits that are one clock; no bit is in two of them.
    same: Vec<Bits>,
}

/// A chain of registers that clock one another is followed this far.
const RIPPLE: usize = 256;

fn each<'a>(df: &'a Dataflow, group: &'a [SignalBits]) -> impl Iterator<Item = Bit> + 'a {
    group.iter().flat_map(|bits| {
        let (low, end) = df.inside(*bits);
        (low..end).map(|b| (bits.signal, b))
    })
}

impl Clocks<'_> {
    /// Takes the clocks behind each group of `same` as one clock.
    fn join(&mut self, same: &[Vec<SignalBits>]) {
        for group in same {
            let mut all = Bits::new();
            for bit in each(self.df, group) {
                let net = self.gating.of(&one_bit(bit));
                all.extend(self.sources(&net.clocks, 0));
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

    /// The bits that `clocks` come from, with those that are the same clock.
    fn domain(&mut self, clocks: &Bits) -> Bits {
        let mut bits = self.sources(clocks, 0);
        for group in &self.same {
            if !group.is_disjoint(&bits) {
                bits.extend(group);
            }
        }
        bits
    }

    /// The bits that `clocks` come from, past the registers that make them.
    fn sources(&mut self, clocks: &Bits, depth: usize) -> Bits {
        clocks.iter().flat_map(|b| self.origin(*b, depth)).collect()
    }

    /// The clock bits behind a bit that a register makes.
    fn origin(&mut self, bit: Bit, depth: usize) -> Bits {
        if let Some(found) = self.found.get(&bit) {
            return found.clone();
        }
        let itself: Bits = [bit].into();
        let End::State(driver) = self.df.root(bit.0, bit.1).end else {
            return itself;
        };
        let clock = self.gating.of_driver.get(&driver);
        let Some(&clock) = clock.filter(|_| depth < RIPPLE) else {
            return itself;
        };
        // Stands for the bit while registers that clock each other are
        // followed.
        self.found.insert(bit, itself.clone());
        let net = self.gating.of(&clock.value);
        let mut out = self.sources(&net.clocks, depth + 1);
        if out.is_empty() {
            out = itself;
        }
        self.found.insert(bit, out.clone());
        out
    }
}

fn domains<'a>(df: &'a Dataflow, same: &[Vec<SignalBits>]) -> Domains {
    // Each clock once, however many modules it goes through.
    let mut all: Vec<NodeRef> = Vec::new();
    let mut numbers: HashMap<NodeRef, usize> = HashMap::new();
    let mut known: HashMap<&NodeRef, usize> = HashMap::new();
    let mut number = |clock: &'a Option<Clock>| {
        let clock = clock.as_ref()?;
        let n = *known.entry(&clock.value).or_insert_with(|| {
            let place = Gating::place(df, clock);
            *numbers.entry(place.clone()).or_insert_with(|| {
                all.push(place);
                all.len() - 1
            })
        });
        Some(n)
    };
    let registers: Vec<Option<usize>> = df.registers.iter().map(|r| number(&r.clock)).collect();
    let ports = df.memories.iter().map(|m| {
        let ports = m.writes.iter().map(|w| number(&w.clock));
        ports.collect::<Vec<_>>()
    });
    let ports: Vec<Vec<Option<usize>>> = ports.collect();
    let named = same.iter().flat_map(|group| each(df, group));
    let mut clocks = Clocks {
        df,
        gating: Gating::new(df, &all, named),
        found: HashMap::new(),
        same: Vec::new(),
    };
    clocks.join(same);
    let mut numbers: BTreeMap<Bits, usize> = BTreeMap::new();
    let mut gated: Vec<Gated> = Vec::new();
    // The domain of each clock, and its place in `gated`.
    let mut places = Vec::new();
    for clock in &all {
        let net = clocks.gating.of(clock);
        let bits = clocks.domain(&net.clocks);
        if bits.is_empty() {
            places.push((None, None));
            continue;
        }
        let next = numbers.len();
        let domain = *numbers.entry(bits).or_insert(next);
        places.push((Some(domain), Some(gated.len())));
        let controls = net.controls.into_iter();
        gated.push(Gated {
            domain,
            registers: Vec::new(),
            memories: Vec::new(),
            controls: controls.map(|c| (c.by, clocks.domain(&c.clocks))).collect(),
        });
    }
    for (i, clock) in registers.iter().enumerate() {
        if let Some(n) = clock.and_then(|n| places[n].1) {
            gated[n].registers.push(i);
        }
    }
    for (i, ports) in ports.iter().enumerate() {
        let used: BTreeSet<usize> = ports.iter().flatten().copied().collect();
        for n in used.into_iter().filter_map(|n| places[n].1) {
            gated[n].memories.push(i);
        }
    }
    let domain = |clock: Option<usize>| clock.and_then(|n| places[n].0);
    let mut out = Domains {
        clocks: vec![Bits::new(); numbers.len()],
        registers: registers.into_iter().map(domain).collect(),
        ports: ports
            .into_iter()
            .map(|p| p.into_iter().map(domain).collect())
            .collect(),
        gated,
    };
    for (bits, n) in numbers {
        out.clocks[n] = bits;
    }
    out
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
                let i = i as usize;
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

struct Finder<'a> {
    df: &'a Dataflow,
    design: &'a Design,
    domains: Domains,
    registers: Registers<'a>,
    /// Whether the registers behind some bits are all in a domain.
    made_in: RefCell<HashMap<(usize, Vec<SignalBits>), bool>>,
}

impl Finder<'_> {
    fn domain(&self, driver: usize) -> Option<usize> {
        self.domains.registers[self.registers.index(driver)?]
    }

    /// The registers and memories that what is in `front` depends on, each
    /// with its domains.
    fn behind(&self, front: &mut Front) -> Vec<(Option<usize>, SignalBits)> {
        let (ends, _) = self.df.ends(front, &BTreeSet::new());
        let mut out = Vec::new();
        for (s, bits) in &ends {
            for (low, end) in bits.iter() {
                for (i, d, low, end) in self.df.drivers_in(*s, low, end) {
                    let bits = SignalBits::new(*s, low, end - low);
                    if d.kind == DriverKind::Memory {
                        let memory = self.df.memories.iter().position(|m| m.signal == *s);
                        let ports = memory.iter().flat_map(|m| &self.domains.ports[*m]);
                        out.extend(ports.map(|domain| (*domain, bits)));
                    } else if is_state(d) {
                        out.push((self.domain(i), bits));
                    }
                }
            }
        }
        out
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
        let found = self.behind(&mut front);
        let made = !found.is_empty() && found.iter().all(|(d, _)| *d == Some(domain));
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

    /// Whether a register does not load at every edge of its clock.
    fn enabled(&self, r: &Register) -> bool {
        r.enables.iter().any(|n| self.df.settled(n) != Some(true))
    }

    /// Bit `at` of what a register loads when no synchronous reset in its
    /// value applies, and the conditions of those resets.
    fn past_resets<'n>(&self, mut n: &'n NodeRef, at: u32, conds: &mut Vec<&'n NodeRef>) -> Term {
        let whole = bit_of(n, at);
        if whole != Term::Logic {
            return whole;
        }
        let fixed = |n| matches!(bit_of(n, at), Term::Const(_));
        while let Node::Mux {
            cond,
            then_value,
            else_value,
            ..
        } = &**n
        {
            n = match self.df.settled(cond) {
                Some(true) => then_value,
                Some(false) => else_value,
                None => {
                    conds.push(cond);
                    match fixed(then_value) {
                        true => else_value,
                        false if fixed(else_value) => then_value,
                        false => return Term::Logic,
                    }
                }
            };
        }
        bit_of(n, at)
    }

    /// Whether the only use of a bit is that one register bit of `domain`
    /// loads it as it is. Two could load different values from one that is
    /// still undecided.
    fn only_loaded(&self, signal: SignalId, bit: u32, domain: usize) -> bool {
        let mut waiting = vec![(signal, bit)];
        let mut loads = 0;
        let mut steps = 0;
        while let Some((signal, bit)) = waiting.pop() {
            steps += 1;
            let mut one = Ranges::default();
            one.add(bit, bit.saturating_add(1));
            let clocks = !self.df.triggered(signal, &one).is_empty();
            let cell = self.df.is_on_unknown_pin(signal, bit);
            let used = clocks || cell || is_output(self.design, signal);
            if used || steps > self.df.drivers.len() {
                return false;
            }
            let same = |t: Term| matches!(t, Term::Copy { signal: s, bit: b, .. } if (s, b) == (signal, bit));
            for &i in self.df.reader_indexes(signal) {
                let i = i as usize;
                let Some(d) = self.df.drivers.get(i) else {
                    continue;
                };
                let to = affected(&d.value, signal, &one);
                if to.within(0, d.width).next().is_none() {
                    continue;
                }
                let value = if is_state(d) {
                    let Some(r) = self.registers.get(i) else {
                        return false;
                    };
                    let reset = r.async_resets().map(|a| &a.when);
                    let mut others = self.df.controls(r).chain(reset);
                    let read = others.any(|n| !affected(n, signal, &one).is_empty());
                    if self.domain(i) != Some(domain) || self.enabled(r) || read {
                        return false;
                    }
                    &r.next
                } else {
                    &d.value
                };
                for (a, b) in affected(value, signal, &one).within(0, d.width) {
                    for at in a..b {
                        let mut resets = Vec::new();
                        let loaded = match is_state(d) {
                            true => self.past_resets(value, at, &mut resets),
                            false => bit_of(value, at),
                        };
                        let read = |n: &&NodeRef| !affected(n, signal, &one).is_empty();
                        if !same(loaded) || resets.iter().any(read) {
                            return false;
                        }
                        match is_state(d) {
                            true => loads += 1,
                            false => waiting.push((d.signal, d.lsb.saturating_add(at))),
                        }
                    }
                }
            }
        }
        loads == 1
    }

    /// The register bit of domain `from` that bit `at` of the value of `r`
    /// is a plain copy of, if only the next register uses the bit it loads.
    fn synchronized(
        &self,
        r: &Register,
        at: u32,
        (from, reach): (usize, &Reach),
        to: usize,
    ) -> Option<(usize, Bit)> {
        let d = &self.df.drivers[r.driver];
        let mut resets = Vec::new();
        let Term::Copy { signal, bit, .. } = self.past_resets(&r.next, at, &mut resets) else {
            return None;
        };
        let root = self.df.root(signal, bit);
        let End::State(source) = root.end else {
            return None;
        };
        let alone = self.domain(source) == Some(from)
            && !reach.any(resets)
            && self.only_loaded(d.signal, d.lsb.saturating_add(at), to);
        alone.then_some((source, (root.signal, root.bit)))
    }

    /// Those of the registers that make bits which another one of them needs
    /// for its next value, such as the bits of a counter, and those others.
    fn related(&self, bits: &[(usize, Bit)]) -> BTreeSet<usize> {
        const MOST: usize = 64;
        let drivers: BTreeSet<usize> = bits.iter().map(|b| b.0).collect();
        let mut out = BTreeSet::new();
        if drivers.len() > MOST || drivers.len() < 2 {
            return out;
        }
        for &driver in &drivers {
            let mut front = Front::default();
            if let Some(r) = self.registers.get(driver) {
                for n in self.df.controls(r).chain([&r.next]) {
                    self.df.read_by(n, (0, u32::MAX), &mut front);
                }
            }
            let (ends, _) = self.df.ends(&mut front, &BTreeSet::new());
            for (other, (signal, bit)) in bits.iter().filter(|b| b.0 != driver) {
                let read = ends.get(signal);
                if read.is_some_and(|r| r.contains(*bit, bit.saturating_add(1))) {
                    out.extend([driver, *other]);
                }
            }
        }
        out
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
                if !r.async_resets().any(same) || self.df.controls(r).next().is_some() {
                    return false;
                }
                let root = match bit_of(&r.next, at) {
                    Term::Const(_) => None,
                    Term::Copy { signal, bit, .. } => Some(self.df.root(signal, bit)),
                    Term::Logic => return false,
                };
                let root = root.filter(|r| !matches!(r.end, End::Const(_)));
                let Some(root) = root else {
                    // The first one can still be undecided when it is read.
                    let d = &self.df.drivers[r.driver];
                    return self.only_loaded(d.signal, d.lsb.saturating_add(at), domain);
                };
                let End::State(driver) = root.end else {
                    return false;
                };
                let next = self.registers.get(driver);
                let Some(next) = next.filter(|_| self.domain(driver) == Some(domain)) else {
                    return false;
                };
                r = next;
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
                self.df.controls(r).for_each(&mut read);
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

    /// The bits that gate or select clocks of another domain than their own,
    /// by their domain and the position in [`Domains::gated`].
    fn gating(&self) -> BTreeMap<(usize, usize), Vec<SignalBits>> {
        let mut out: BTreeMap<_, BTreeMap<SignalId, Ranges>> = BTreeMap::new();
        for (i, gated) in self.domains.gated.iter().enumerate() {
            for (by, clocks) in &gated.controls {
                let mut front = Front::default();
                for p in by {
                    self.df.read_by(&p.value, (p.low, p.end), &mut front);
                }
                for (from, bits) in self.behind(&mut front) {
                    let from = from.filter(|from| self.domains.clocks[*from] != *clocks);
                    if let Some(from) = from.filter(|from| *from != gated.domain) {
                        let of = out.entry((from, i)).or_default();
                        of.entry(bits.signal).or_default().add(bits.lsb, bits.end());
                    }
                }
            }
        }
        out.into_iter().map(|(at, of)| (at, listed(of))).collect()
    }

    fn crossings_from(
        &self,
        from: usize,
        gating: &BTreeMap<(usize, usize), Vec<SignalBits>>,
        out: &mut Vec<Crossing>,
    ) {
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
        let add = |out: &mut Vec<_>, kind, from_bits, to_bits, to: usize, protection| {
            out.push(Crossing {
                kind,
                from: from_bits,
                to: to_bits,
                from_clocks: as_bits(&self.domains.clocks[from]),
                to_clocks: as_bits(&self.domains.clocks[to]),
                protection,
            });
        };
        // By the domain they reach and the signal that holds them, or the
        // crossing they are in: the synchronized bits and their crossings.
        let mut words: BTreeMap<_, (BTreeSet<Bit>, BTreeSet<usize>)> = BTreeMap::new();
        type Shared = (usize, Protection, Vec<SignalBits>);
        let mut resets: BTreeMap<Shared, Vec<SignalBits>> = BTreeMap::new();
        for &i in &reach.loaded {
            let Some(r) = self.registers.index(i) else {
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
            let control = reach.any(self.df.controls(r));
            if data.is_empty() && !control {
                continue;
            }
            let each = data.iter().flat_map(|(a, b)| a..b);
            let synchronized = || {
                let each = each.map(|at| self.synchronized(r, at, (from, &reach), to));
                each.collect::<Option<Vec<_>>>()
            };
            let protection = if control {
                Protection::None
            } else if self.made_by(to, &r.enables) {
                Protection::Enable
            } else if let Some(sources) = synchronized() {
                let related = self.related(&sources);
                for (driver, bit) in sources {
                    let names = self.registers.names(driver, bit);
                    let signals = names.iter().map(|n| n.0).chain([bit.0]);
                    let mut keys: BTreeSet<_> = signals.map(|s| (to, Some(s), 0)).collect();
                    if related.contains(&driver) {
                        keys.insert((to, None, out.len()));
                    }
                    for key in keys {
                        let word = words.entry(key).or_default();
                        word.0.extend(names.first());
                        word.1.insert(out.len());
                    }
                }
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
            let behind = reach.behind(self.df, self.df.controls(r).chain([&r.next]));
            add(out, CrossingKind::Data, behind, bits, to, protection);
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
                    out,
                    CrossingKind::Data,
                    reach.behind(self.df, all),
                    vec![bits],
                    to,
                    protection,
                );
            }
        }
        for ((to, protection, behind), bits) in resets {
            add(out, CrossingKind::Reset, behind, bits, to, protection);
        }
        for ((_, i), bits) in gating.range((from, 0)..(from.saturating_add(1), 0)) {
            let gated = &self.domains.gated[*i];
            let registers = gated.registers.iter().map(|r| {
                let d = &self.df.drivers[self.df.registers[*r].driver];
                SignalBits::new(d.signal, d.lsb, d.width)
            });
            let memories = gated.memories.iter().map(|m| {
                let signal = self.df.memories[*m].signal;
                SignalBits::new(signal, 0, self.df.numbers.width(signal))
            });
            let to = registers.chain(memories).collect();
            let (kind, none) = (CrossingKind::Data, Protection::None);
            add(out, kind, bits.clone(), to, gated.domain, none);
        }
        for (bits, crossings) in words.into_values() {
            if bits.len() > 1 && !self.df.is_gray(&bits, &self.registers) {
                for i in crossings {
                    out[i].protection = Protection::Skewed;
                }
            }
        }
    }
}

impl Dataflow {
    /// The clock domains of the design. A register without a clock of its
    /// own, or with one that never changes, is in none. The clocks of each
    /// group in `same` count as one, such as two inputs that the same clock
    /// drives. A gated or selected clock stands for every clock it is made
    /// of. A group of one bit says that the bit is a clock and no enable.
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
        let finder = Finder {
            df: self,
            design,
            registers: Registers::new(self),
            made_in: RefCell::default(),
            domains,
        };
        let gating = finder.gating();
        for from in 0..finder.domains.clocks.len() {
            finder.crossings_from(from, &gating, &mut out);
        }
        out
    }
}
