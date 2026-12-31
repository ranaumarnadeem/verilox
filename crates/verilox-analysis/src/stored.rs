// SPDX-License-Identifier: Apache-2.0
//! Registers in modules that only store what their parent gives them, such as
//! the flip-flops of a library.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use verilox_elab::{Design, InstanceId};
use verilox_span::internal::on_large_stack;

use crate::cone::{driven, ByBits};
use crate::dataflow::{Dataflow, Driver, DriverKind, Origin, Register};
use crate::exec::{cut, exact, MAX_DEPTH};
use crate::gating::Bit;
use crate::node::{is_replication, signal_name, BySignal, Node, NodeRef};
use crate::select::SignalBits;

/// Most assignments that are followed inside the module of a register.
const ASSIGNMENTS: u32 = 4;

/// A net that holds the bits of a register from `at` up.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Net {
    pub at: u32,
    pub bits: SignalBits,
}

/// What a register loads and the nets that hold it, both in the instance
/// that uses it.
pub(crate) struct Stored {
    pub value: NodeRef,
    pub nets: Vec<Net>,
}

/// The bits of a signal that a value is.
fn plain(n: &Node) -> Option<SignalBits> {
    match n {
        Node::Signal { signal, lsb, width } => Some(SignalBits::new(*signal, *lsb, *width)),
        Node::Slice { base, lsb, width } => {
            let of = plain(base).filter(|of| lsb.saturating_add(*width) <= of.width)?;
            Some(SignalBits::new(of.signal, of.lsb + lsb, *width))
        }
        _ => None,
    }
}

/// `a` for the concatenation `{a}`.
fn alone(mut n: &NodeRef) -> &NodeRef {
    while let Node::Op { op, args, .. } = &**n {
        match args.as_slice() {
            [a] if op == "{}" => n = a,
            _ => break,
        }
    }
    n
}

/// `value & {8{cond}}` as its condition and its value.
pub(crate) fn masked<'a>(op: &str, args: &'a [NodeRef]) -> Option<(&'a NodeRef, &'a NodeRef)> {
    let [a, b] = args else { return None };
    let mask = |mask: &'a NodeRef, value: &'a NodeRef| match &**mask {
        Node::Op { op, args, .. } if is_replication(op) => match args.as_slice() {
            [cond] if cond.width() == Some(1) && mask.width() == value.width() => {
                Some((alone(cond), value))
            }
            _ => None,
        },
        _ => None,
    };
    (op == "&").then(|| mask(a, b).or_else(|| mask(b, a)))?
}

/// Drivers by bits, for signals such as a bus of which each bit has its own
/// driver.
#[derive(Clone, Debug, Default)]
pub(crate) struct Wires {
    pub drivers: BySignal<ByBits>,
    /// Drivers that only copy bits of the signal.
    copies: BySignal<ByBits>,
}

impl Wires {
    fn new(df: &Dataflow) -> Wires {
        const MANY: usize = 16;
        type Lists = BySignal<Vec<(u32, u32, usize)>>;
        let (mut drivers, mut copies) = (Lists::default(), Lists::default());
        for (i, d) in df.drivers.iter().enumerate() {
            if df.indexes_of(d.signal).len() >= MANY {
                let (low, end) = driven(d);
                drivers.entry(d.signal).or_default().push((low, end, i));
            }
            let from = plain(&d.value).filter(|_| d.kind == DriverKind::Comb);
            if let Some(from) = from.filter(|f| df.reader_indexes(f.signal).len() >= MANY) {
                let copied = (from.lsb, from.lsb.saturating_add(from.width), i);
                copies.entry(from.signal).or_default().push(copied);
            }
        }
        let sorted = |lists: Lists| -> BySignal<ByBits> {
            let sorted = lists.into_iter().map(|(s, of)| (s, ByBits::new(of)));
            sorted.collect()
        };
        Wires {
            drivers: sorted(drivers),
            copies: sorted(copies),
        }
    }
}

/// How deep the walk of a value may recurse on the stack of the caller.
const NESTED: u32 = 64;

/// The walk of a value would recurse deeper than it may.
struct TooDeep;

/// What a part of a value became, by where it is and how many more assignments
/// could be followed. Holds the part, so that no other one gets its place.
type Known = HashMap<(*const Node, u32), (NodeRef, Option<NodeRef>)>;

/// The step from a module to the instance that contains it.
struct Step<'a> {
    df: &'a Dataflow,
    inside: InstanceId,
    /// Nets of the module, and of its parent.
    own: Vec<Net>,
    above: Vec<Net>,
    /// Whether the register loads an input of the module.
    given: bool,
    values: Known,
    conds: Known,
    /// How deep the walk is, and may be.
    nested: u32,
    most: u32,
    too_deep: bool,
}

impl Step<'_> {
    /// Runs a part of the walk one level further down.
    fn nest(&mut self, f: impl FnOnce(&mut Self) -> Option<NodeRef>) -> Option<NodeRef> {
        if self.nested >= self.most {
            self.too_deep = true;
            return None;
        }
        self.nested += 1;
        let out = f(self);
        self.nested -= 1;
        out
    }

    /// Finds the nets that hold the register.
    fn spread(&mut self) {
        let mut next = 0;
        while let Some(net) = self.own.get(next).copied() {
            next += 1;
            let end = net.bits.lsb.saturating_add(net.bits.width);
            let copies: Cow<[u32]> = match self.df.wires().copies.get(&net.bits.signal) {
                Some(all) => {
                    let near = all.near(net.bits.lsb, end);
                    let mut near: Vec<u32> = near.map(|i| i as u32).collect();
                    near.sort_unstable();
                    near.into()
                }
                None => self.df.reader_indexes(net.bits.signal).into(),
            };
            for &i in copies.iter() {
                let Some(d) = self.df.drivers.get(i as usize) else {
                    continue;
                };
                let Some(from) = plain(&d.value) else {
                    continue;
                };
                let low = from.lsb.max(net.bits.lsb);
                let high = from.lsb.saturating_add(from.width).min(end);
                if d.kind != DriverKind::Comb || from.signal != net.bits.signal || low >= high {
                    continue;
                }
                let bits = SignalBits::new(d.signal, d.lsb + (low - from.lsb), high - low);
                let to = Net {
                    at: net.at + (low - net.bits.lsb),
                    bits,
                };
                if self.df.only_driver(bits).is_none() {
                    continue;
                }
                match &d.origin {
                    Origin::PortOut { instance, .. } if *instance == self.inside => {
                        self.above.push(to);
                    }
                    Origin::Process { instance, .. }
                        if *instance == self.inside && !self.own.contains(&to) =>
                    {
                        self.own.push(to);
                    }
                    _ => {}
                }
            }
        }
        self.above.sort_by_key(|n| (n.at, n.bits));
        self.above.dedup_by(|n, below| {
            let next = below.bits.lsb.saturating_add(below.bits.width);
            let joins = n.at == below.at + below.bits.width
                && (n.bits.signal, n.bits.lsb) == (below.bits.signal, next);
            below.bits.width += if joins { n.bits.width } else { 0 };
            joins
        });
    }

    /// Bits of the register as the parent names them.
    fn held(&self, bits: SignalBits) -> Option<NodeRef> {
        let end = bits.lsb.saturating_add(bits.width);
        let net = self.own.iter().find(|n| {
            let of = n.bits;
            of.signal == bits.signal && of.lsb <= bits.lsb && end <= of.lsb.saturating_add(of.width)
        })?;
        let from = net.at + (bits.lsb - net.bits.lsb);
        let mut args: Vec<NodeRef> = Vec::new();
        let mut at = from;
        while at < from + bits.width {
            let last = from + bits.width;
            let here = |n: &&Net| n.at <= at && at < n.at + n.bits.width;
            let (signal, lsb, high) = match self.above.iter().find(here) {
                Some(n) => (n.bits.signal, n.bits.lsb + (at - n.at), n.at + n.bits.width),
                // Bits that the parent does not connect keep their name.
                None => {
                    let next = self.above.iter().map(|n| n.at).filter(|n| *n > at).min();
                    (bits.signal, bits.lsb + (at - from), next.unwrap_or(last))
                }
            };
            let width = high.min(last) - at;
            args.push(Node::Signal { signal, lsb, width }.into());
            at += width;
        }
        args.reverse();
        Some(match args.len() {
            1 => args.remove(0),
            _ => NodeRef::from(Node::Op {
                op: "{}".into(),
                args,
                width: bits.width,
                signed: false,
            }),
        })
    }

    /// What the parent connects to bits of an input of the module.
    fn connected(&self, bits: SignalBits) -> Option<NodeRef> {
        let d = self.df.only_driver(bits)?;
        let here = matches!(&d.origin, Origin::PortIn { instance, .. } if *instance == self.inside);
        here.then(|| part_of(d, bits))
    }

    /// What the register loads, when that is an input of the module, a
    /// constant or its own value on every path.
    fn loaded(&mut self, n: &NodeRef, assignments: u32) -> Option<NodeRef> {
        let key = n.part().map(|p| (p, assignments));
        if let Some((_, known)) = key.and_then(|k| self.values.get(&k)) {
            return known.clone();
        }
        let out = self.nest(|step| step.loaded_parts(n, assignments));
        self.values
            .extend(key.map(|k| (k, (n.clone(), out.clone()))));
        out
    }

    fn loaded_parts(&mut self, n: &NodeRef, assignments: u32) -> Option<NodeRef> {
        match &**n {
            Node::Const(_) | Node::Hold => Some(n.clone()),
            Node::Signal { signal, lsb, width } => {
                let bits = SignalBits::new(*signal, *lsb, *width);
                if let Some(held) = self.held(bits) {
                    return Some(held);
                }
                if let Some(value) = self.connected(bits) {
                    self.given = true;
                    return Some(value);
                }
                let d = self.df.only_driver(bits)?;
                let d = Some(d).filter(|d| d.kind == DriverKind::Comb)?;
                let inside = matches!(d.origin, Origin::Process { .. });
                let value = part_of(d, bits);
                let left = assignments.checked_sub(1).filter(|_| inside)?;
                self.loaded(&value, left)
            }
            Node::Slice { base, lsb, width } => {
                let total = base.width()?;
                let base = self.loaded(base, assignments)?;
                Some(exact(cut(base, *lsb, *width, total), *width))
            }
            Node::Mux {
                cond,
                then_value,
                else_value,
                parallel,
            } => Some(NodeRef::from(Node::Mux {
                cond: self.condition(cond)?,
                then_value: self.loaded(then_value, assignments)?,
                else_value: self.loaded(else_value, assignments)?,
                parallel: *parallel,
            })),
            Node::Op {
                op,
                args,
                width,
                signed,
            } => {
                let args = match masked(op, args) {
                    Some((_, value)) => {
                        let part = |a: &NodeRef| match a.same(value) {
                            true => self.loaded(a, assignments),
                            false => self.condition(a),
                        };
                        args.iter().map(part).collect::<Option<_>>()?
                    }
                    None if op == "{}" => {
                        let part = |a| self.loaded(a, assignments);
                        args.iter().map(part).collect::<Option<_>>()?
                    }
                    None => return None,
                };
                Some(NodeRef::from(Node::Op {
                    op: op.clone(),
                    args,
                    width: *width,
                    signed: *signed,
                }))
            }
            _ => None,
        }
    }

    /// A condition with what the parent connects in place of the inputs, or
    /// nothing when it tests the register.
    fn condition(&mut self, n: &NodeRef) -> Option<NodeRef> {
        if let Node::Signal { signal, lsb, width } = &**n {
            let bits = SignalBits::new(*signal, *lsb, *width);
            if self.own.iter().any(|n| n.bits.signal == *signal) {
                return None;
            }
            return Some(self.connected(bits).unwrap_or_else(|| n.clone()));
        }
        if let Node::Dynamic { signal, .. } = &**n {
            if self.own.iter().any(|n| n.bits.signal == *signal) {
                return None;
            }
        }
        if n.operands().next().is_none() {
            return Some(n.clone());
        }
        let key = n.part().map(|p| (p, 0));
        if let Some((_, known)) = key.and_then(|k| self.conds.get(&k)) {
            return known.clone();
        }
        let out = self.nest(|step| {
            let operands = n.operands().map(|a| step.condition(a));
            let operands: Option<Vec<NodeRef>> = operands.collect();
            operands.map(|o| NodeRef::from(n.with_operands(o)))
        });
        self.conds
            .extend(key.map(|k| (k, (n.clone(), out.clone()))));
        out
    }
}

/// Registers by their drivers, and the nets that hold them.
pub(crate) struct Registers<'a> {
    pub df: &'a Dataflow,
    of_driver: HashMap<usize, usize>,
    nets: RefCell<HashMap<usize, Rc<[Net]>>>,
}

impl<'a> Registers<'a> {
    pub fn new(df: &'a Dataflow) -> Registers<'a> {
        let all = df.registers.iter().enumerate();
        Registers {
            df,
            of_driver: all.map(|(i, r)| (r.driver, i)).collect(),
            nets: RefCell::default(),
        }
    }

    pub fn index(&self, driver: usize) -> Option<usize> {
        self.of_driver.get(&driver).copied()
    }

    pub fn get(&self, driver: usize) -> Option<&'a Register> {
        self.df.registers.get(self.index(driver)?)
    }

    /// What the design calls a bit of a register: that of each net that
    /// holds it, or the bit itself.
    pub fn names(&self, driver: usize, bit: Bit) -> Vec<Bit> {
        let (Some(r), Some(d)) = (self.get(driver), self.df.drivers.get(driver)) else {
            return vec![bit];
        };
        let mut nets = self.nets.borrow_mut();
        let nets = nets.entry(driver).or_insert_with(|| self.df.held(r).into());
        let at = bit.1 - d.lsb;
        let here = nets
            .iter()
            .filter(|n| n.at <= at && at - n.at < n.bits.width);
        let mut names: Vec<Bit> = here
            .map(|n| (n.bits.signal, n.bits.lsb + (at - n.at)))
            .collect();
        if names.is_empty() {
            names.push(bit);
        }
        names
    }

    /// The first of [`Registers::names`].
    pub fn name(&self, driver: usize, bit: Bit) -> Bit {
        self.names(driver, bit).first().copied().unwrap_or(bit)
    }
}

fn part_of(d: &Driver, bits: SignalBits) -> NodeRef {
    let value = cut(d.value.clone(), bits.lsb - d.lsb, bits.width, d.width);
    exact(value, bits.width)
}

/// Names of the nets of the parent that hold a register.
pub(crate) fn net_names(design: &Design, stored: &Option<Stored>) -> Vec<String> {
    let nets = stored.iter().flat_map(|s| &s.nets);
    nets.map(|n| signal_name(design, n.bits.signal, n.bits.lsb, n.bits.width))
        .collect()
}

impl Dataflow {
    /// What a register loads when no asynchronous reset applies.
    pub(crate) fn loaded<'a>(&'a self, d: &'a Driver, r: &Register) -> &'a NodeRef {
        r.async_resets().fold(&d.value, |v, reset| match &**v {
            Node::Mux {
                cond,
                then_value,
                else_value,
                ..
            } => match *cond == reset.when {
                true => else_value,
                false => then_value,
            },
            _ => v,
        })
    }

    pub(crate) fn wires(&self) -> &Wires {
        self.wires.get_or_init(|| Wires::new(self))
    }

    /// The register as the instance that uses it sees it, when its own
    /// module only stores what it is given.
    fn stored(&self, r: &Register, most: u32) -> Result<Option<Stored>, TooDeep> {
        let Some(d) = self.drivers.get(r.driver) else {
            return Ok(None);
        };
        let bits = SignalBits::new(d.signal, d.lsb, d.width);
        let mut out: Option<Stored> = None;
        let mut value = self.loaded(d, r).clone();
        let mut nets = vec![Net { at: 0, bits }];
        while let Some(inside) = nets.first().map(|n| n.bits.signal.instance()) {
            if value.depth() > MAX_DEPTH {
                break;
            }
            let mut step = Step {
                df: self,
                inside,
                own: nets,
                above: Vec::new(),
                given: false,
                values: Known::default(),
                conds: Known::default(),
                nested: 0,
                most,
                too_deep: false,
            };
            step.spread();
            if step.above.is_empty() {
                break;
            }
            let loaded = step.loaded(&value, ASSIGNMENTS);
            if step.too_deep {
                return Err(TooDeep);
            }
            let Some(loaded) = loaded.filter(|_| step.given) else {
                break;
            };
            nets = step.above;
            value = loaded;
            out = Some(Stored {
                value: value.clone(),
                nets: nets.clone(),
            });
        }
        Ok(out)
    }

    /// Runs `f` with how deep it may recurse, on a large stack when that of
    /// the caller is not enough.
    fn on_any_stack<T: Send>(&self, f: impl Fn(u32) -> Result<T, TooDeep> + Sync) -> Option<T> {
        f(NESTED)
            .or_else(|TooDeep| on_large_stack(|| f(MAX_DEPTH)))
            .ok()
    }

    /// The nets that hold the value of a register where the design uses it:
    /// its own signal or, when its module only stores what its parent gives
    /// it, such as a flip-flop of a library, the nets of the parent. Lowest
    /// bits first; bits that the parent does not connect have no net.
    pub fn nets(&self, register: &Register) -> Vec<SignalBits> {
        self.held(register).iter().map(|n| n.bits).collect()
    }

    fn held(&self, register: &Register) -> Vec<Net> {
        let stored = self.on_any_stack(|most| self.stored(register, most));
        stored.flatten().map_or_else(
            || {
                let d = self.drivers.get(register.driver);
                let bits = d.map(|d| SignalBits::new(d.signal, d.lsb, d.width));
                bits.map(|bits| Net { at: 0, bits }).into_iter().collect()
            },
            |stored| stored.nets,
        )
    }

    /// [`Dataflow::stored`] of each register.
    pub(crate) fn all_stored(&self) -> Vec<Option<Stored>> {
        let each = |most| self.registers.iter().map(move |r| self.stored(r, most));
        let all = self.on_any_stack(|most| each(most).collect());
        // Past the deepest walk, the other registers still have their nets.
        all.unwrap_or_else(|| {
            on_large_stack(|| each(MAX_DEPTH).map(|s| s.ok().flatten()).collect())
        })
    }
}
