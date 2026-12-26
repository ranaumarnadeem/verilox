// SPDX-License-Identifier: Apache-2.0
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, VecDeque};

use verilox_const::{Bit, LogicVec};
use verilox_elab::ir::Edge;
use verilox_elab::SignalId;

use crate::clock::Clock;
use crate::dataflow::{Dataflow, Driver, DriverKind, Register, Reset};
use crate::exec::slice;
use crate::index::{Lists, Numbers};
use crate::node::{is_replication, ByPart, Node, NodeRef};
use crate::ranges::Ranges;
use crate::select::SignalBits;

/// The bits that have a fixed value; the others are x.
struct Known<'a> {
    values: HashMap<SignalId, LogicVec>,
    /// Whether the values are those of a latch, which has every value that
    /// it only ever loads once it has been open.
    latch: bool,
    sizes: &'a Numbers,
    /// The bits that were given.
    fixed: BTreeMap<SignalId, Ranges>,
    /// What is known of the parts of the value that is looked at.
    parts: RefCell<ByPart<Option<LogicVec>>>,
    /// Parts, and what is left of them.
    reduced: RefCell<ByPart<(NodeRef, Reduced)>>,
}

/// A value with what is known in place of the signals, and what is known of
/// its value.
type Reduced = (NodeRef, Option<LogicVec>);

fn is_01(b: Bit) -> bool {
    matches!(b, Bit::Zero | Bit::One)
}

/// `v` without what is not known, or nothing when no bit is.
fn known_part(v: LogicVec) -> Option<LogicVec> {
    if v.is_known() {
        return Some(v.with_signed(false));
    }
    // LRM 11.4.8: a z operand counts as x.
    let v = v.or(&LogicVec::zeros(v.width())).with_signed(false);
    (v != LogicVec::xs(v.width())).then_some(v)
}

/// The result of an operator on operands of their own widths (LRM 11.6.1).
fn apply(op: &str, args: &[LogicVec], width: u32, signed: bool) -> Option<LogicVec> {
    let to = |v: &LogicVec, w: u32| v.clone().with_signed(signed).resize(w);
    let widest = args.iter().map(LogicVec::width).max()?;
    Some(match (op, args) {
        ("{}", _) => LogicVec::concat(args)?,
        (_, [a]) => match op {
            "~" => to(a, width).not(),
            "-" => to(a, width).neg(),
            "+" => to(a, width),
            "!" => a.logical_not(),
            "&" => a.reduce_and(),
            "|" => a.reduce_or(),
            "^" => a.reduce_xor(),
            "~&" => a.reduce_nand(),
            "~|" => a.reduce_nor(),
            "~^" => a.reduce_xnor(),
            "$signed" | "$unsigned" => a.clone(),
            _ if is_replication(op) => {
                let count = op.trim_matches(['{', '}']).parse().ok()?;
                a.replicate(count)?
            }
            _ => return None,
        },
        (_, [a, b]) => {
            let both = |f: fn(&LogicVec, &LogicVec) -> LogicVec| f(&to(a, width), &to(b, width));
            let compare =
                |f: fn(&LogicVec, &LogicVec) -> LogicVec| f(&to(a, widest), &to(b, widest));
            match op {
                "&" => both(LogicVec::and),
                "|" => both(LogicVec::or),
                "^" => both(LogicVec::xor),
                "~^" => both(LogicVec::xnor),
                "+" => both(LogicVec::add),
                "-" => both(LogicVec::sub),
                "*" => both(LogicVec::mul),
                "/" => both(LogicVec::div),
                "%" => both(LogicVec::rem),
                "<" => compare(LogicVec::lt),
                "<=" => compare(LogicVec::le),
                ">" => compare(LogicVec::gt),
                ">=" => compare(LogicVec::ge),
                // The operands hold x where a bit is not known, so that an
                // x that is compared for has no answer.
                "==" | "===" if b.is_known() || a.is_known() => compare(LogicVec::logic_eq),
                "!=" | "!==" if b.is_known() || a.is_known() => compare(LogicVec::logic_ne),
                "==?" => compare(LogicVec::wildcard_eq),
                "!=?" => compare(LogicVec::wildcard_ne),
                "&&" => a.logical_and(b),
                "||" => a.logical_or(b),
                "<<" | "<<<" => to(a, width).shl(b),
                ">>" => to(a, width).shr(b),
                ">>>" => to(a, width).ashr(b),
                _ => return None,
            }
        }
        _ => return None,
    })
}

/// `n` with zeros written above it up to `width` bits.
fn widened(n: NodeRef, width: Option<u32>) -> NodeRef {
    let own = n.width();
    let pad = match (own, width) {
        (Some(own), Some(width)) if own < width => width - own,
        _ => return n,
    };
    let zeros = Node::Const(LogicVec::zeros(pad));
    concat(vec![zeros.into(), n], width.unwrap_or(0))
}

fn concat(args: Vec<NodeRef>, width: u32) -> NodeRef {
    let op = "{}".into();
    let signed = false;
    NodeRef::from(Node::Op {
        op,
        args,
        width,
        signed,
    })
}

impl Known<'_> {
    /// Forgets what is known of parts when it was not for a latch, or was.
    fn for_latch(&mut self, latch: bool) {
        if self.latch != latch {
            self.latch = latch;
            self.reduced.get_mut().clear();
        }
    }

    /// The value of a driver from which it does not get the bits that were
    /// given.
    fn override_bits(&self, value: NodeRef, d: &Driver) -> NodeRef {
        let end = d.lsb.saturating_add(d.width);
        let fixed = self.fixed.get(&d.signal);
        let given: Vec<(u32, u32)> = fixed.iter().flat_map(|r| r.within(d.lsb, end)).collect();
        let Some(all) = self.values.get(&d.signal).filter(|_| !given.is_empty()) else {
            return value;
        };
        let total = value.width().unwrap_or(d.width).max(d.width);
        let mut args = Vec::new();
        let mut top = end;
        let rest = |low: u32, top: u32| slice(value.clone(), low - d.lsb, top - low, total);
        for (low, end) in given.into_iter().rev() {
            if end < top {
                args.push(rest(end, top));
            }
            let known = all.part_select(Some(low.into()), end - low);
            args.push(Node::Const(known).into());
            top = low;
        }
        if d.lsb < top {
            args.push(rest(d.lsb, top));
        }
        concat(args, d.width)
    }

    fn signal(&self, signal: SignalId, lsb: u32, width: u32) -> Option<LogicVec> {
        let all = self.values.get(&signal)?;
        known_part(all.part_select(Some(i64::from(lsb)), width))
    }

    /// What is known of a value, in its own width or fewer bits when those
    /// above are 0.
    fn value(&self, n: &NodeRef) -> Option<LogicVec> {
        let part = n.part();
        if let Some(known) = part.and_then(|p| self.parts.borrow().get(&p).cloned()) {
            return known;
        }
        let out = self.chosen(n);
        let known = part.map(|p| (p, out.clone()));
        self.parts.borrow_mut().extend(known);
        out
    }

    fn chosen(&self, n: &NodeRef) -> Option<LogicVec> {
        let mut n = n;
        let held = |n: &Node| self.latch && matches!(n, Node::Hold);
        // Long chains of conditions nest in the last branch.
        let mut others: Vec<Option<LogicVec>> = Vec::new();
        let first = n;
        let last = loop {
            match &**n {
                _ if !n.same(first) && n.part().is_some() => break self.value(n),
                Node::Mux {
                    cond,
                    then_value,
                    else_value,
                    ..
                } => match self.value(cond).and_then(|c| c.to_bool()) {
                    Some(true) => n = then_value,
                    Some(false) => n = else_value,
                    None if held(then_value) => n = else_value,
                    None => {
                        others.push(self.value(then_value));
                        n = else_value;
                    }
                },
                _ if held(n) => break others.pop()?,
                _ => break self.plain(n),
            }
        };
        let unknown = LogicVec::xs(1);
        let mut v = last?;
        for other in others {
            v = known_part(LogicVec::conditional(&unknown, &other?, &v))?;
        }
        Some(v)
    }

    fn plain(&self, n: &Node) -> Option<LogicVec> {
        match n {
            Node::Const(v) => known_part(v.clone()),
            Node::Signal { signal, lsb, width } => self.signal(*signal, *lsb, *width),
            Node::Slice { base, lsb, width } => {
                let base = self.value(base)?.resize(lsb.saturating_add(*width));
                known_part(base.part_select(Some(i64::from(*lsb)), *width))
            }
            Node::Dynamic {
                signal,
                index,
                width,
                stride,
                bias,
            } => {
                let at = position(self.value(index), *stride, *bias)?;
                self.signal(*signal, u32::try_from(at).ok()?, *width)
            }
            Node::Select {
                base,
                index,
                width,
                stride,
                bias,
            } => {
                let at = position(self.value(index), *stride, *bias)?;
                let end = u32::try_from(at.checked_add(i64::from(*width))?).ok()?;
                let base = base.width().filter(|w| end <= *w).and(self.value(base))?;
                known_part(base.resize(end).part_select(Some(at), *width))
            }
            Node::Op {
                op,
                args,
                width,
                signed,
            } => {
                let values: Vec<Option<LogicVec>> = args.iter().map(|a| self.value(a)).collect();
                operate(op, args, values, *width, *signed)
            }
            _ => None,
        }
    }

    fn reduce(&self, n: &NodeRef) -> Reduced {
        let part = n.part();
        if let Some((_, known)) = part.and_then(|p| self.reduced.borrow().get(&p).cloned()) {
            return known;
        }
        let (node, value) = self.reduce_parts(n);
        let out = match value {
            Some(v) if v.is_known() => {
                let v = v.resize(n.width().unwrap_or(v.width()));
                (NodeRef::from(Node::Const(v.clone())), Some(v))
            }
            value => (node, value),
        };
        let known = part.map(|p| (p, (n.clone(), out.clone())));
        self.reduced.borrow_mut().extend(known);
        out
    }

    fn reduce_parts(&self, n: &NodeRef) -> Reduced {
        match &**n {
            Node::Const(v) => (n.clone(), known_part(v.clone())),
            Node::Signal { signal, lsb, width } => {
                let value = self.signal(*signal, *lsb, *width);
                let node = match &value {
                    Some(v) => pieces(*signal, *lsb, v),
                    None => n.clone(),
                };
                (node, value)
            }
            Node::Slice { base, lsb, width } => {
                let (base, v) = self.reduce(base);
                let value = v.and_then(|v| {
                    let v = v.resize(lsb.saturating_add(*width));
                    known_part(v.part_select(Some(i64::from(*lsb)), *width))
                });
                let node = Node::Slice {
                    base,
                    lsb: *lsb,
                    width: *width,
                };
                (node.into(), value)
            }
            Node::Dynamic {
                signal,
                index,
                width,
                stride,
                bias,
            } => {
                let (index, value) = self.reduce(index);
                let size = self.sizes.width(*signal);
                if let Some(lsb) = inside(position(value, *stride, *bias), *width, size) {
                    return self.reduce_parts(&NodeRef::from(Node::Signal {
                        signal: *signal,
                        lsb,
                        width: *width,
                    }));
                }
                let node = Node::Dynamic {
                    signal: *signal,
                    index,
                    width: *width,
                    stride: *stride,
                    bias: *bias,
                };
                (node.into(), None)
            }
            Node::Select {
                base,
                index,
                width,
                stride,
                bias,
            } => {
                let (index, value) = self.reduce(index);
                let size = base.width().unwrap_or(0);
                if let Some(lsb) = inside(position(value, *stride, *bias), *width, size) {
                    let (base, v) = self.reduce(base);
                    let v = v.map(|v| v.resize(size).part_select(Some(lsb.into()), *width));
                    return (slice(base, lsb, *width, size), v.and_then(known_part));
                }
                let node = Node::Select {
                    base: self.reduce(base).0,
                    index,
                    width: *width,
                    stride: *stride,
                    bias: *bias,
                };
                (node.into(), None)
            }
            Node::Mux { .. } => {
                let mut open = Vec::new();
                let mut at = n;
                while let Node::Mux {
                    cond,
                    then_value,
                    else_value,
                    parallel,
                } = &**at
                {
                    if !at.same(n) && at.part().is_some() {
                        break;
                    }
                    let (cond, value) = self.reduce(cond);
                    at = match value.and_then(|v| v.to_bool()) {
                        Some(true) => then_value,
                        Some(false) => else_value,
                        None => {
                            open.push((cond, self.reduce(then_value), *parallel));
                            else_value
                        }
                    };
                }
                let unknown = LogicVec::xs(1);
                let (mut node, mut value) = self.reduce(at);
                for (cond, (then_node, then), parallel) in open.into_iter().rev() {
                    value = match (&*then_node, &*node) {
                        (Node::Hold, _) if self.latch => value,
                        (_, Node::Hold) if self.latch => then,
                        _ => then
                            .zip(value)
                            .and_then(|(a, b)| known_part(LogicVec::conditional(&unknown, &a, &b))),
                    };
                    node = NodeRef::from(Node::Mux {
                        cond,
                        then_value: then_node,
                        else_value: node,
                        parallel,
                    });
                }
                (widened(node, n.width()), value)
            }
            Node::Op {
                op,
                args,
                width,
                signed,
            } => {
                let (args, values): (Vec<NodeRef>, Vec<Option<LogicVec>>) =
                    args.iter().map(|a| self.reduce(a)).unzip();
                let value = operate(op, &args, values, *width, *signed);
                let node = Node::Op {
                    op: op.clone(),
                    args,
                    width: *width,
                    signed: *signed,
                };
                (node.into(), value)
            }
            Node::Unknown(args) => {
                let args = args.iter().map(|a| self.reduce(a).0).collect();
                (Node::Unknown(args).into(), None)
            }
            Node::Hold => (n.clone(), None),
        }
    }

    /// Whether a value reads something that is known.
    fn touches(&self, n: &Node) -> bool {
        let mut found = false;
        n.visit_parts(&mut |n| {
            if let Node::Signal { signal, .. } | Node::Dynamic { signal, .. } = n {
                found = found || self.values.contains_key(signal);
            }
        });
        found
    }

    fn touches_register(&self, r: &Register) -> bool {
        let clock = r.clock.iter().map(|c| &c.value);
        let resets = r.async_resets().chain(&r.sync_reset).map(|r| &r.when);
        let mut read = clock.chain(resets).chain(&r.enables).chain([&r.next]);
        read.any(|n| self.touches(n))
    }

    fn condition(&self, n: &NodeRef) -> (NodeRef, Option<bool>) {
        let (node, value) = self.reduce(n);
        (node, value.and_then(|v| v.to_bool()))
    }

    fn clock(&self, clock: &Clock) -> Clock {
        let mut out = Clock {
            value: self.reduce(&clock.value).0,
            edge: clock.edge,
        };
        while let Node::Op { op, args, .. } = &*out.value {
            let [inner] = args.as_slice() else { break };
            if !matches!(&**op, "~" | "!") || inner.width() != Some(1) {
                break;
            }
            out = Clock {
                value: inner.clone(),
                edge: match out.edge {
                    Edge::Pos => Edge::Neg,
                    Edge::Neg => Edge::Pos,
                    other => other,
                },
            };
        }
        out
    }

    fn reset(&self, reset: &mut Option<Reset>) {
        if reset.as_mut().is_some_and(|r| !self.applies(r)) {
            *reset = None;
        }
    }

    /// Whether a reset can still apply.
    fn applies(&self, r: &mut Reset) -> bool {
        let (when, truth) = self.condition(&r.when);
        r.when = when;
        truth != Some(false)
    }

    /// Conditions without the ones that always hold, or `None` when they
    /// never all do.
    fn enables(&self, conds: &[NodeRef]) -> Option<Vec<NodeRef>> {
        let mut out = Vec::new();
        for c in conds {
            match self.condition(c) {
                (_, Some(true)) => {}
                (_, Some(false)) => return None,
                (c, None) => out.push(c),
            }
        }
        Some(out)
    }
}

/// The lowest bit that a run-time index selects, when all of it is known.
fn position(index: Option<LogicVec>, stride: i64, bias: i64) -> Option<i64> {
    let index = index.filter(LogicVec::is_known)?.to_i64()?;
    index.checked_mul(stride)?.checked_add(bias)
}

/// `at` when all of the `width` bits from there are in a value of `size`.
fn inside(at: Option<i64>, width: u32, size: u32) -> Option<u32> {
    let at = u32::try_from(at?).ok()?;
    (at.checked_add(width)? <= size).then_some(at)
}

/// [`apply`] on operands of which `values` is known.
fn operate(
    op: &str,
    args: &[NodeRef],
    values: Vec<Option<LogicVec>>,
    width: u32,
    signed: bool,
) -> Option<LogicVec> {
    if values.iter().all(Option::is_none) {
        return None;
    }
    // LRM 11.4.6: an x in the right operand matches anything, one that
    // stands for a bit that is not known does not.
    let known = |v: &Option<LogicVec>| v.as_ref().is_some_and(LogicVec::is_known);
    if matches!(op, "==?" | "!=?") && !args.get(1).is_some_and(|n| matches!(**n, Node::Const(_))) {
        values.get(1).filter(|v| known(v))?;
    }
    let own = |(a, v): (&NodeRef, Option<LogicVec>)| {
        let width = a.width()?;
        Some(v.map_or_else(|| LogicVec::xs(width), |v| v.resize(width)))
    };
    let values: Option<Vec<LogicVec>> = args.iter().zip(values).map(own).collect();
    known_part(apply(op, &values?, width, signed)?)
}

/// Bits of a signal from `lsb` up, with constants for those in `v`.
fn pieces(signal: SignalId, lsb: u32, v: &LogicVec) -> NodeRef {
    let mut args = Vec::new();
    let mut end = v.width();
    while let Some(top) = end.checked_sub(1) {
        let known = is_01(v.get(top));
        let mut low = top;
        while low > 0 && is_01(v.get(low - 1)) == known {
            low -= 1;
        }
        args.push(NodeRef::from(match known {
            true => Node::Const(v.part_select(Some(i64::from(low)), end - low)),
            false => Node::Signal {
                signal,
                lsb: lsb.saturating_add(low),
                width: end - low,
            },
        }));
        end = low;
    }
    match args.len() {
        1 => args.remove(0),
        _ => concat(args, v.width()),
    }
}

/// Follows constants through the design from `given` on.
fn propagate<'a>(df: &'a Dataflow, given: &[(SignalBits, LogicVec)]) -> Known<'a> {
    let mut known = Known {
        values: HashMap::new(),
        latch: false,
        fixed: BTreeMap::new(),
        sizes: &df.numbers,
        parts: RefCell::default(),
        reduced: RefCell::default(),
    };
    for (bits, value) in given {
        let (low, end) = df.inside(*bits);
        known.fixed.entry(bits.signal).or_default().add(low, end);
        learn(df, &mut known, bits.signal, low, &value.resize(end - low));
    }
    // First in, first out: a value that reads many bits is not looked at
    // again for each of them.
    let mut waiting: VecDeque<usize> = (0..df.drivers.len()).collect();
    let mut listed = vec![true; df.drivers.len()];
    while let Some(i) = waiting.pop_front() {
        let Some(d) = df.drivers.get(i) else { continue };
        listed[i] = false;
        if !matches!(d.kind, DriverKind::Comb | DriverKind::Latch) || d.width == 0 {
            continue;
        }
        known.latch = d.kind == DriverKind::Latch;
        known.parts.borrow_mut().clear();
        let Some(mut value) = known.value(&d.value).map(|v| v.resize(d.width)) else {
            continue;
        };
        let end = d.lsb.saturating_add(d.width);
        let alone = df.drivers_in(d.signal, d.lsb, end).nth(1).is_none();
        if !alone {
            continue;
        }
        if let Some(fixed) = known.fixed.get(&d.signal) {
            for (a, b) in fixed.within(d.lsb, end) {
                (a..b).for_each(|bit| value.set(bit - d.lsb, Bit::X));
            }
        }
        if learn(df, &mut known, d.signal, d.lsb, &value) {
            for r in df.reader_indexes(d.signal) {
                if !std::mem::replace(&mut listed[*r], true) {
                    waiting.push_back(*r);
                }
            }
        }
    }
    known
}

/// Adds what `value` says about the bits from `lsb` up; whether that is new.
fn learn(df: &Dataflow, known: &mut Known, signal: SignalId, lsb: u32, value: &LogicVec) -> bool {
    let size = df.numbers.width(signal);
    if lsb == 0 && value.width() == size && !known.values.contains_key(&signal) {
        let value = known_part(value.clone());
        let new = value.is_some();
        known.values.extend(value.map(|v| (signal, v)));
        return new;
    }
    let mut new = false;
    for i in (0..value.width()).filter(|i| is_01(value.get(*i))) {
        let all = known.values.entry(signal);
        let all = all.or_insert_with(|| LogicVec::xs(size));
        let at = lsb.saturating_add(i);
        if at < size && !is_01(all.get(at)) {
            all.set(at, value.get(i));
            new = true;
        }
    }
    new
}

impl Dataflow {
    /// The dataflow while some bits have fixed values, such as a test mode
    /// input: those bits and what follows from them are constants, and
    /// branches that cannot be taken are gone. A latch that can only load
    /// one value counts as having it. Diagnostics stay the ones of the
    /// design as it is.
    pub fn with_constants(&self, given: &[(SignalBits, LogicVec)]) -> Dataflow {
        self.roomy(|| self.given(given))
    }

    fn given(&self, given: &[(SignalBits, LogicVec)]) -> Dataflow {
        let mut known = propagate(self, given);
        let mut df = self.clone();
        df.wires = Default::default();
        if known.values.is_empty() {
            return df;
        }
        for d in &mut df.drivers {
            known.for_latch(d.kind == DriverKind::Latch);
            let bits = known.signal(d.signal, d.lsb, d.width);
            match bits.filter(|v| d.width > 0 && v.is_known()) {
                Some(v) => {
                    d.value = Node::Const(v).into();
                    d.kind = match d.kind {
                        DriverKind::Initial => DriverKind::Initial,
                        _ => DriverKind::Comb,
                    };
                }
                None => {
                    if known.touches(&d.value) {
                        d.value = known.reduce(&d.value).0;
                    }
                    d.value = known.override_bits(d.value.clone(), d);
                }
            }
            if d.kind == DriverKind::Latch && !d.value.holds() {
                d.kind = DriverKind::Comb;
            }
        }
        known.for_latch(false);
        let kinds: Vec<DriverKind> = df.drivers.iter().map(|d| d.kind).collect();
        let is = |i: usize, kind: DriverKind| kinds.get(i) == Some(&kind);
        df.latches.retain(|l| is(l.driver, DriverKind::Latch));
        df.registers.retain(|r| is(r.driver, DriverKind::Register));
        for r in &mut df.registers {
            if let Some(d) = self.drivers.get(r.driver) {
                r.next = known.override_bits(r.next.clone(), d);
            }
            if !known.touches_register(r) {
                continue;
            }
            r.clock = r.clock.as_ref().map(|c| known.clock(c));
            known.reset(&mut r.async_reset);
            r.other_resets.retain_mut(|r| known.applies(r));
            known.reset(&mut r.sync_reset);
            let never = || vec![Node::Const(LogicVec::zeros(1)).into()];
            r.enables = known.enables(&r.enables).unwrap_or_else(never);
            r.next = known.reduce(&r.next).0;
        }
        for m in &mut df.memories {
            m.writes.retain_mut(|w| {
                let Some(enables) = known.enables(&w.enables) else {
                    return false;
                };
                w.enables = enables;
                w.clock = w.clock.as_ref().map(|c| known.clock(c));
                w.address = known.reduce(&w.address).0;
                w.data = known.reduce(&w.data).0;
                true
            });
            for r in &mut m.reads {
                r.address = known.reduce(&r.address).0;
            }
        }
        let mut read = Vec::new();
        for (i, d) in df.drivers.iter().enumerate() {
            for s in d.value.signals() {
                read.extend(df.numbers.get(s).map(|n| (n, i)));
            }
        }
        df.readers = Lists::new(df.numbers.len(), &read);
        df
    }
}
