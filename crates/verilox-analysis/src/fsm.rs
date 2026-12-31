// SPDX-License-Identifier: Apache-2.0
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::fmt::Write;
use std::rc::Rc;

use verilox_const::LogicVec;
use verilox_elab::internal::is_element_signed;
use verilox_elab::{Base, Design, SignalId, Ty, Value};
use verilox_span::internal::on_large_stack;

use crate::dataflow::{Dataflow, Driver, DriverKind, Register};
use crate::given::Known;
use crate::node::{is_operator, node_text, signal_name, total_width, ByPart, Node, NodeRef};
use crate::select::SignalBits;
use crate::stored::{masked, Net, Stored};

/// One transition of a state machine.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Transition {
    /// State it leaves.
    pub source: LogicVec,
    /// State it enters.
    pub target: LogicVec,
    /// Conditions besides the current state, all of which must hold.
    pub when: Vec<NodeRef>,
}

/// A register whose next value is a constant chosen by testing its own
/// value.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct StateMachine {
    /// The signal that holds the state: the register or, when its module only
    /// stores what its parent gives it, a net of the parent.
    pub signal: SignalId,
    /// Lowest bit of the state in the signal, above 0 for a member of a
    /// structure or an element of an array.
    pub lsb: u32,
    /// Number of bits of the state.
    pub width: u32,
    /// Reset state, if the register resets to a constant.
    pub reset: Option<LogicVec>,
    /// Every state the register can hold: the reset state, other constants
    /// that asynchronous resets or initial values load, and every target.
    pub states: Vec<LogicVec>,
    /// Transitions in priority order. Staying in a state is not listed.
    pub transitions: Vec<Transition>,
}

/// A constant that the register loads and what leads to it.
struct Leaf {
    /// The states that are possible, when a condition says.
    allowed: Option<Vec<LogicVec>>,
    /// The states that are not, when none does.
    excluded: Rc<HashSet<LogicVec>>,
    /// Conditions that do not test the state.
    conds: Vec<NodeRef>,
    to: LogicVec,
}

/// What a condition says about the state: it is one of the values
/// (`true`) or none of them (`false`).
fn state_test(n: &Node, st: &Reg) -> Option<(bool, Vec<LogicVec>)> {
    let Node::Op { op, args, .. } = n else {
        let one = || LogicVec::from_u64(1, 1, false);
        return (st.is_enum && st.is(n) && st.width == 1).then(|| (true, vec![one()]));
    };
    match (&**op, args.as_slice()) {
        ("!", [a]) => state_test(a, st).map(|(pos, vs)| (!pos, vs)),
        ("||", [a, b]) => match (state_test(a, st)?, state_test(b, st)?) {
            ((true, mut x), (true, y)) => {
                x.extend(y);
                Some((true, x))
            }
            _ => None,
        },
        ("&&", [a, b]) => match (state_test(a, st)?, state_test(b, st)?) {
            ((false, mut x), (false, y)) => {
                x.extend(y);
                Some((false, x))
            }
            _ => None,
        },
        ("==" | "===" | "!=" | "!==", [x, y]) => {
            let v = match (&**x, &**y) {
                (s, Node::Const(v)) | (Node::Const(v), s) if st.is(s) => v,
                _ => return None,
            };
            let equal = equal_state(v, st)?;
            Some((op.starts_with('='), equal.into_iter().collect()))
        }
        _ => None,
    }
}

/// The state value for which `state == v` holds, `Some(None)` when none
/// does. LRM 11.8.2: both sides extend to the wider width, with sign only
/// when both are signed.
fn equal_state(v: &LogicVec, st: &Reg) -> Option<Option<LogicVec>> {
    if !v.is_known() {
        return None;
    }
    let signed = st.signed && v.is_signed();
    if v.width() <= st.width {
        let ext = v.clone().with_signed(signed).resize(st.width);
        return Some(Some(ext.with_signed(false)));
    }
    let low = v.resize(st.width).with_signed(false);
    let back = low
        .clone()
        .with_signed(signed)
        .resize(v.width())
        .with_signed(false);
    Some((back == v.clone().with_signed(false)).then_some(low))
}

fn norm(v: &LogicVec, width: u32) -> Option<LogicVec> {
    let v = v.resize(width).with_signed(false);
    v.is_known().then_some(v)
}

/// Bits of a constant with zeros above it.
fn constant_part(v: &LogicVec, at: u32, width: u32) -> Option<LogicVec> {
    let all = v.width().max(at.saturating_add(width));
    let v = v.clone().with_signed(false).resize(all);
    norm(&v.part_select(Some(i64::from(at)), width), width)
}

fn conjuncts(n: &NodeRef, out: &mut Vec<NodeRef>) {
    match &**n {
        Node::Op { op, args, .. } if op == "&&" && args.len() == 2 => {
            args.iter().for_each(|a| conjuncts(a, out));
        }
        _ => out.push(n.clone()),
    }
}

fn bool_const(b: bool) -> NodeRef {
    Node::Const(LogicVec::from_u64(1, u64::from(b), false)).into()
}

fn not(n: NodeRef) -> NodeRef {
    Node::logic("!", vec![n]).into()
}

fn const_truth(n: &Node) -> Option<bool> {
    match n {
        Node::Const(v) => v.to_bool(),
        _ => None,
    }
}

/// Whether the value is one bit wide, so that its truth is its value.
fn is_bool(n: &Node) -> bool {
    match n {
        Node::Signal { width, .. }
        | Node::Slice { width, .. }
        | Node::Dynamic { width, .. }
        | Node::Select { width, .. } => *width == 1,
        Node::Const(v) => v.width() == 1,
        Node::Op { op, width, .. } => *width == 1 && is_operator(op),
        _ => false,
    }
}

/// An operand of a value operator: simplified only when one bit wide, where
/// its value is its truth.
fn operand(n: &NodeRef) -> NodeRef {
    if is_bool(n) {
        simplify(n)
    } else {
        n.clone()
    }
}

/// `!n`, with double negation removed and `||` distributed so that the
/// result splits into conjuncts.
fn negate(n: &NodeRef) -> NodeRef {
    match &**n {
        Node::Const(v) => match v.to_bool() {
            Some(b) => bool_const(!b),
            None => not(n.clone()),
        },
        Node::Op { op, args, .. } => match (&**op, args.as_slice()) {
            ("!", [a]) if is_bool(a) => a.clone(),
            ("~", [a]) if is_bool(a) && is_bool(n) => a.clone(),
            ("||", [a, b]) => Node::logic("&&", vec![negate(a), negate(b)]).into(),
            _ => not(n.clone()),
        },
        _ => not(n.clone()),
    }
}

/// Simplifies a condition without changing its truth. Also keeps the
/// value of a one-bit expression.
fn simplify(n: &NodeRef) -> NodeRef {
    let Node::Op {
        op,
        args,
        width,
        signed,
    } = &**n
    else {
        return n.clone();
    };
    let same = |a: NodeRef, b: NodeRef| {
        NodeRef::from(Node::Op {
            op: op.clone(),
            args: vec![a, b],
            width: *width,
            signed: *signed,
        })
    };
    match (&**op, args.as_slice()) {
        ("!", [a]) => negate(&simplify(a)),
        ("&&" | "||" | "&" | "|", [a, b]) => {
            let (a, b) = if op.len() == 2 {
                (simplify(a), simplify(b))
            } else {
                (operand(a), operand(b))
            };
            let and = op.starts_with('&');
            let logical = op.len() == 2 || (is_bool(&a) && is_bool(&b));
            match (const_truth(&a), const_truth(&b)) {
                (Some(v), _) | (_, Some(v)) if v != and => bool_const(v),
                (Some(_), _) if logical && is_bool(&b) => b,
                (_, Some(_)) if logical && is_bool(&a) => a,
                _ if logical => Node::logic(if and { "&&" } else { "||" }, vec![a, b]).into(),
                _ => same(a, b),
            }
        }
        ("==" | "!=", [a, b]) => {
            let (a, b) = (operand(a), operand(b));
            let (k, other) = match (&*a, &*b) {
                (Node::Const(k), o) if is_bool(o) => (k, &b),
                (o, Node::Const(k)) if is_bool(o) => (k, &a),
                _ => return same(a, b),
            };
            // A signed one-bit value equal to a wider signed 1 would need
            // to sign-extend to 1, which it never does.
            let one_ok = k.width() == 1 || !signed;
            match (k.to_u64().filter(|&v| v == 0 || one_ok), op == "==") {
                (Some(1), true) | (Some(0), false) => other.clone(),
                (Some(0), true) | (Some(1), false) => negate(other),
                _ => same(a, b),
            }
        }
        _ => n.clone(),
    }
}

fn known(c: &NodeRef, facts: &[(NodeRef, bool)]) -> Option<bool> {
    if let Some(b) = const_truth(c) {
        return Some(b);
    }
    if let Some((_, v)) = facts.iter().find(|(f, _)| f == c) {
        return Some(*v);
    }
    let Node::Op { op, args, .. } = &**c else {
        return None;
    };
    match (&**op, args.as_slice()) {
        ("!" | "~", [a]) if is_bool(a) && is_bool(c) => known(a, facts).map(|v| !v),
        ("&&" | "||", [a, b]) => {
            let and = op == "&&";
            match (known(a, facts), known(b, facts)) {
                (Some(v), _) | (_, Some(v)) if v != and => Some(v),
                (Some(_), Some(_)) => Some(and),
                _ => None,
            }
        }
        _ => None,
    }
}

fn assume(c: &NodeRef, value: bool, facts: &mut Vec<(NodeRef, bool)>) {
    if let Node::Op { op, args, .. } = &**c {
        match (&**op, args.as_slice()) {
            ("!" | "~", [a]) if is_bool(a) && is_bool(c) => return assume(a, !value, facts),
            ("&&", [a, b]) if value => {
                assume(a, true, facts);
                return assume(b, true, facts);
            }
            ("||", [a, b]) if !value => {
                assume(a, false, facts);
                return assume(b, false, facts);
            }
            _ => {}
        }
    }
    facts.push((c.clone(), value));
}

/// `f` applied to the operands of a condition made of `!`, `&&` and `||`.
fn rebuilt(c: &NodeRef, f: impl FnMut(&NodeRef) -> NodeRef) -> NodeRef {
    match &**c {
        Node::Op { op, args, .. } if matches!(&**op, "!" | "&&" | "||") => {
            simplify(&NodeRef::from(Node::Op {
                op: op.clone(),
                args: args.iter().map(f).collect(),
                width: 1,
                signed: false,
            }))
        }
        _ => c.clone(),
    }
}

/// Replaces the parts of a condition that `facts` decide by constants.
fn reduce(c: &NodeRef, facts: &[(NodeRef, bool)]) -> NodeRef {
    match known(c, facts) {
        Some(v) => bool_const(v),
        None => rebuilt(c, |a| reduce(a, facts)),
    }
}

/// Paths longer than this are only deduplicated: reducing each condition by
/// all others is quadratic.
const PRUNE_LIMIT: usize = 64;

/// Reduces each condition of a path by the others and drops those that
/// become true. Each condition is reduced only by conditions that are kept
/// or not yet visited, so the kept ones still imply every dropped one.
fn prune(mut path: Vec<NodeRef>) -> Vec<NodeRef> {
    if path.len() > PRUNE_LIMIT {
        let mut seen = HashSet::new();
        path.retain(|c| seen.insert(c.clone()));
        return path;
    }
    let mut out: Vec<NodeRef> = Vec::new();
    for (i, c) in path.iter().enumerate() {
        let mut facts = Vec::new();
        for p in out.iter().chain(&path[i + 1..]) {
            assume(p, true, &mut facts);
        }
        let r = reduce(c, &facts);
        if const_truth(&r) == Some(true) {
            continue;
        }
        let mut parts = Vec::new();
        conjuncts(&r, &mut parts);
        for p in parts {
            if !out.contains(&p) {
                out.push(p);
            }
        }
    }
    out
}

/// The state register as the walk sees it.
struct Reg {
    sig: SignalId,
    lsb: u32,
    width: u32,
    signed: bool,
    is_enum: bool,
}

impl Reg {
    fn is(&self, n: &Node) -> bool {
        matches!(n, Node::Signal { signal, lsb, width }
            if (*signal, *lsb, *width) == (self.sig, self.lsb, self.width))
    }
}

/// Most combinational signals between the register and the value that it
/// loads, such as the output of a module.
const THROUGH: u32 = 8;

/// Most work for one register, where a step costs as much as `STEP`
/// conditions that are compared or kept.
const WORK: usize = 1 << 25;
const STEP: usize = 64;

struct Walk<'a> {
    st: Reg,
    df: &'a Dataflow,
    value: &'a NodeRef,
    through: u32,
    path: Vec<NodeRef>,
    facts: Vec<(NodeRef, bool)>,
    /// The state is one of these; `None` when no condition says.
    allowed: Option<Vec<LogicVec>>,
    /// The state is none of these.
    excluded: HashSet<LogicVec>,
    /// Those in the order in which the path excludes them.
    order: Vec<LogicVec>,
    /// A copy of `excluded` that leaves share until it changes.
    shared: Option<Rc<HashSet<LogicVec>>>,
    out: Vec<Leaf>,
    work: usize,
}

impl Walk<'_> {
    /// Adds a condition to the path. Returns `false` when no state is left.
    fn enter(&mut self, c: NodeRef, value: bool) -> bool {
        assume(&c, value, &mut self.facts);
        let c = if value { c } else { negate(&c) };
        let mut parts = Vec::new();
        conjuncts(&c, &mut parts);
        for c in parts {
            match state_test(&c, &self.st) {
                Some((one_of, vs)) => self.restrict(one_of, vs),
                None => self.path.push(c),
            }
        }
        self.live().is_none_or(|mut live| live.next().is_some())
    }

    fn restrict(&mut self, one_of: bool, vs: Vec<LogicVec>) {
        if !one_of {
            for v in vs {
                if self.excluded.insert(v.clone()) {
                    self.order.push(v);
                    self.shared = None;
                }
            }
            return;
        }
        self.allowed = Some(match self.allowed.take() {
            Some(a) => a.into_iter().filter(|v| vs.contains(v)).collect(),
            None => vs,
        });
    }

    /// The states that are possible on the path, when it says.
    fn live(&self) -> Option<impl Iterator<Item = &LogicVec>> {
        let all = self.allowed.as_ref()?.iter();
        Some(all.filter(|v| !self.excluded.contains(*v)))
    }

    /// Whether a test of the state holds on the path.
    fn decided(&self, c: &NodeRef) -> Option<bool> {
        let (one_of, vs) = state_test(c, &self.st)?;
        let is = match self.live() {
            Some(mut live) => {
                let is = vs.contains(live.next()?);
                live.all(|v| vs.contains(v) == is).then_some(is)?
            }
            None if vs.iter().all(|v| self.excluded.contains(v)) => false,
            None => return None,
        };
        Some(is == one_of)
    }

    /// Whether a condition in the value can depend on the state.
    fn tests_state(&self) -> bool {
        let wires = States::new(&self.st, self.df).wires;
        let mut from: HashSet<SignalId> = wires.into_keys().collect();
        from.insert(self.st.sig);
        let reads = |n: &NodeRef| {
            let mut found = false;
            n.visit_parts(&mut |n| {
                if let Node::Signal { signal, .. } | Node::Dynamic { signal, .. } = n {
                    found |= from.contains(signal);
                }
            });
            found
        };
        let mut open = vec![(self.value, 0)];
        let mut parts: ByPart<()> = ByPart::default();
        let mut drivers = HashSet::new();
        while let Some((n, through)) = open.pop() {
            if n.part().is_some_and(|p| parts.insert(p, ()).is_some()) {
                continue;
            }
            match &**n {
                Node::Mux {
                    cond,
                    then_value,
                    else_value,
                    ..
                } => {
                    if reads(cond) {
                        return true;
                    }
                    open.extend([(else_value, through), (then_value, through)]);
                }
                Node::Signal { signal, lsb, width } if through < THROUGH => {
                    let end = lsb.saturating_add(*width);
                    let new = self.df.drivers_in(*signal, *lsb, end);
                    let new = new.filter(|(i, d, ..)| {
                        d.kind == DriverKind::Comb && drivers.insert((*i, through))
                    });
                    open.extend(new.map(|(_, d, ..)| (&d.value, through + 1)));
                }
                Node::Op { op, .. } if op != "{}" && reads(n) => return true,
                _ => open.extend(n.operands().map(|n| (n, through))),
            }
        }
        false
    }

    /// Collects the leaves of a next-state value, whose bits from `at` up
    /// are the state. Returns `false` when a leaf is neither a constant nor
    /// the state itself.
    fn leaves(&mut self, n: &NodeRef, at: u32) -> bool {
        let end = at.saturating_add(self.st.width);
        let before = self.work;
        self.work += STEP + self.facts.len();
        const TRIAL: usize = 1 << 12;
        if self.work > WORK || before < TRIAL && self.work >= TRIAL && !self.tests_state() {
            return false;
        }
        match &**n {
            Node::Const(v) => {
                let Some(to) = constant_part(v, at, self.st.width) else {
                    return true;
                };
                self.work += self.path.len();
                let allowed: Option<Vec<_>> = self.live().map(|live| live.cloned().collect());
                let excluded = match allowed {
                    Some(_) => Rc::default(),
                    None => {
                        let shared = &mut self.shared;
                        shared
                            .get_or_insert_with(|| Rc::new(self.excluded.clone()))
                            .clone()
                    }
                };
                self.out.push(Leaf {
                    allowed,
                    excluded,
                    conds: self.path.clone(),
                    to,
                });
                true
            }
            Node::Hold => true,
            Node::Signal { width, .. } if *width < end => false,
            Node::Signal {
                signal: sig, lsb, ..
            } if *sig == self.st.sig && lsb.saturating_add(at) == self.st.lsb => true,
            Node::Signal {
                signal: sig, lsb, ..
            } if self.through < THROUGH => {
                match next_value(self.df, *sig, lsb.saturating_add(at), self.st.width) {
                    Some((v, at)) => {
                        self.through += 1;
                        let ok = self.leaves(v, at);
                        self.through -= 1;
                        ok
                    }
                    None => false,
                }
            }
            Node::Slice { base, lsb, width } if *width >= end => {
                self.leaves(base, lsb.saturating_add(at))
            }
            Node::Op { op, args, .. } if op == "{}" => {
                let mut low = 0u32;
                for a in args.iter().rev() {
                    let Some(w) = a.width() else {
                        return false;
                    };
                    let high = low.saturating_add(w);
                    if at < high {
                        return at >= low && end <= high && self.leaves(a, at - low);
                    }
                    low = high;
                }
                false
            }
            Node::Mux {
                cond,
                then_value: then,
                else_value: els,
                ..
            } => self.choice(cond, then, els, at),
            Node::Op { op, args, .. } => match masked(op, args) {
                Some((cond, value)) => {
                    let none = Node::Const(LogicVec::zeros(end)).into();
                    let inverted = match &**cond {
                        Node::Op { op, args, .. } if op == "~" => args.first(),
                        _ => None,
                    };
                    let cond = inverted.map_or_else(|| cond.clone(), |c| not(c.clone()));
                    self.choice(&cond, value, &none, at)
                }
                None => false,
            },
            _ => false,
        }
    }

    fn choice(&mut self, cond: &NodeRef, then: &NodeRef, els: &NodeRef, at: u32) -> bool {
        let c = simplify(cond);
        match known(&c, &self.facts).or_else(|| self.decided(&c)) {
            Some(true) => return self.leaves(then, at),
            Some(false) => return self.leaves(els, at),
            None => {}
        }
        [(then, true), (els, false)].into_iter().all(|(n, value)| {
            let (path, facts, order) = (self.path.len(), self.facts.len(), self.order.len());
            let allowed = self.allowed.clone();
            let ok = !self.enter(c.clone(), value) || self.leaves(n, at);
            self.path.truncate(path);
            self.facts.truncate(facts);
            self.allowed = allowed;
            for v in self.order.drain(order..) {
                self.excluded.remove(&v);
                self.shared = None;
            }
            ok
        })
    }
}

/// The value that the bits of a combinational signal come from, and where in
/// it they start, as in the two-process style with `state <= next_state`.
fn next_value(df: &Dataflow, sig: SignalId, lsb: u32, width: u32) -> Option<(&NodeRef, u32)> {
    let d = df.only_driver(SignalBits::new(sig, lsb, width))?;
    (d.kind == DriverKind::Comb).then(|| (&d.value, lsb - d.lsb))
}

/// A signal, or a member or an element of it.
struct Part<'a> {
    signed: bool,
    names: &'a [(String, LogicVec)],
}

/// The part of `ty` that is exactly bits `lsb..lsb + width`.
fn part(ty: &Ty, lsb: u32, width: u32) -> Option<Part<'_>> {
    let named = |signed| {
        let fits = |(_, v): &&(String, LogicVec)| v.width() == width;
        let names = ty.enum_values.first().filter(fits);
        Part {
            signed,
            names: names.map_or(&[], |_| &ty.enum_values),
        }
    };
    let (value, element) = (ty.width(), ty.elem_width);
    let at = lsb.checked_rem(value)?;
    if at == 0 && width == value {
        return Some(named(ty.signed));
    }
    let mut inner =
        ty.packed
            .iter()
            .enumerate()
            .skip(1)
            .rev()
            .scan(element, |size, (dims, (l, r))| {
                let count = u32::try_from(l.abs_diff(*r)).unwrap_or(u32::MAX);
                *size = size.saturating_mul(count.saturating_add(1));
                Some((dims, *size))
            });
    if let Some((dims, _)) =
        inner.find(|&(_, size)| width == size && at.checked_rem(size) == Some(0))
    {
        return Some(named(is_element_signed(ty, dims)));
    }
    if !matches!(ty.base, Base::Enum | Base::Struct | Base::Union) {
        return None;
    }
    let at = at.checked_rem(element)?;
    if at == 0 && width == element {
        return Some(named(is_element_signed(ty, ty.packed.len())));
    }
    let end = at.checked_add(width)?;
    ty.members
        .iter()
        .filter(|m| m.offset <= at && end <= m.offset.saturating_add(total_width(&m.ty)))
        .find_map(|m| part(&m.ty, at - m.offset, width))
}

/// Whether [`part`] can be less than the whole type.
fn has_parts(ty: &Ty) -> bool {
    let of_enums = matches!(ty.base, Base::Enum) && ty.elem_width < ty.width();
    !ty.members.is_empty() || !ty.unpacked.is_empty() || ty.packed.len() > 1 || of_enums
}

/// Parts of registers that are compared with a constant.
fn tested_parts(
    design: &Design,
    df: &Dataflow,
    signals: impl Iterator<Item = SignalId>,
) -> HashMap<SignalId, BTreeSet<(u32, u32)>> {
    let mut out: HashMap<SignalId, BTreeSet<(u32, u32)>> = HashMap::new();
    for sig in signals {
        let ty = design[sig.instance()]
            .signals
            .get(sig.index())
            .map(|s| &s.ty);
        if ty.is_some_and(has_parts) {
            out.entry(sig).or_default();
        }
    }
    if out.is_empty() {
        return out;
    }
    let mut readers: Vec<usize> = out
        .keys()
        .flat_map(|sig| df.reader_indexes(*sig))
        .map(|&i| i as usize)
        .collect();
    readers.sort_unstable();
    readers.dedup();
    let mut test = |n: &Node| {
        let Node::Op { op, args, .. } = n else { return };
        if !matches!(&**op, "==" | "===" | "!=" | "!==") {
            return;
        }
        let [a, b] = args.as_slice() else { return };
        if let (Node::Signal { signal, lsb, width }, Node::Const(_))
        | (Node::Const(_), Node::Signal { signal, lsb, width }) = (&**a, &**b)
        {
            if let Some(parts) = out.get_mut(signal) {
                parts.insert((*lsb, *width));
            }
        }
    };
    for d in readers.into_iter().filter_map(|i| df.drivers.get(i)) {
        d.value.visit_parts(&mut test);
    }
    out
}

/// A combinational signal that reads the state, such as `idle` in
/// `assign idle = state == IDLE`, or another one that does.
struct Wire<'a> {
    drivers: Vec<&'a Driver>,
    /// Whether it reads anything else.
    other: bool,
}

/// Pairs of a condition and a state that are looked at. The conditions of a
/// larger state machine are listed as they are.
const DECIDED: usize = 1 << 20;

/// Conditions that the transitions of a state machine can have together.
const LISTED: usize = 1 << 22;

/// The states of a register, with the conditions that each of them decides.
struct States<'a> {
    st: &'a Reg,
    df: &'a Dataflow,
    wires: HashMap<SignalId, Wire<'a>>,
    /// The drivers of the wires, each after those that it reads.
    order: Vec<&'a Driver>,
    /// Signals that conditions read.
    used: HashSet<SignalId>,
    /// The conditions, with a number for those that read the state.
    conds: HashMap<NodeRef, Option<usize>>,
    numbers: HashMap<LogicVec, usize>,
    known: Vec<Known<'a>>,
    /// What is left of each condition that has a number in each state.
    left: Vec<Vec<Option<NodeRef>>>,
    /// Whether one of them has decided a test of the state.
    tested: bool,
}

/// A condition, with its number when it reads the state.
type Cond = (NodeRef, Option<usize>);

impl<'a> States<'a> {
    fn new(st: &'a Reg, df: &'a Dataflow) -> States<'a> {
        let mut out = States {
            st,
            df,
            wires: HashMap::new(),
            order: Vec::new(),
            used: HashSet::new(),
            conds: HashMap::new(),
            numbers: HashMap::new(),
            known: Vec::new(),
            left: Vec::new(),
            tested: false,
        };
        // What reads a signal that has nothing but the state can be decided
        // in each state too.
        let mut open = VecDeque::from([st.sig]);
        let mut seen = HashSet::from([st.sig]);
        let mut drivers = HashSet::new();
        while let Some(signal) = open.pop_front() {
            for &i in df.reader_indexes(signal) {
                let d = df
                    .drivers
                    .get(i as usize)
                    .filter(|d| d.kind == DriverKind::Comb);
                let Some(d) = d.filter(|d| d.signal != st.sig && !drivers.contains(&i)) else {
                    continue;
                };
                let (true, other) = out.reads(&d.value) else {
                    continue;
                };
                drivers.insert(i);
                out.order.push(d);
                let wire = out.wires.entry(d.signal).or_insert_with(|| Wire {
                    drivers: Vec::new(),
                    other: df.drivers_of(d.signal).any(|d| d.kind != DriverKind::Comb),
                });
                wire.drivers.push(d);
                wire.other |= other;
                if !wire.other && seen.insert(d.signal) {
                    open.push_back(d.signal);
                }
            }
        }
        out
    }

    /// The drivers that the conditions depend on.
    fn needed(&self) -> impl Iterator<Item = &'a Driver> {
        let mut used = self.used.clone();
        let mut out = Vec::new();
        for d in self.order.iter().rev().copied() {
            if used.contains(&d.signal) {
                used.extend(d.value.signals());
                out.push(d);
            }
        }
        out.into_iter().rev()
    }

    /// Whether `n` reads the state, and whether it reads anything else.
    fn reads(&self, n: &Node) -> (bool, bool) {
        let (mut state, mut other) = (false, false);
        let (low, end) = (self.st.lsb, self.st.lsb.saturating_add(self.st.width));
        n.visit_parts(&mut |n| match n {
            Node::Signal { signal, lsb, width } if *signal == self.st.sig => {
                let to = lsb.saturating_add(*width);
                state |= *lsb < end && low < to;
                other |= *lsb < low || end < to;
            }
            Node::Dynamic { signal, .. } if *signal == self.st.sig => (state, other) = (true, true),
            Node::Signal { signal, .. } | Node::Dynamic { signal, .. } => {
                let bits = match n {
                    Node::Signal { lsb, width, .. } => *lsb..lsb.saturating_add(*width),
                    _ => 0..u32::MAX,
                };
                let here =
                    |d: &&Driver| d.lsb < bits.end && bits.start < d.lsb.saturating_add(d.width);
                let wire = self.wires.get(signal);
                let wire = wire.filter(|w| w.drivers.iter().any(here));
                state |= wire.is_some();
                other |= wire.is_none_or(|w| w.other);
            }
            Node::Unknown(_) => other = true,
            _ => {}
        });
        (state, other)
    }

    /// Takes note of a condition and numbers it when it reads the state.
    fn add(&mut self, c: NodeRef) -> Cond {
        if let Some(number) = self.conds.get(&c) {
            return (c, *number);
        }
        let (read, _) = self.reads(&c);
        let number = read.then_some(self.left.len());
        self.left.extend(number.map(|_| Vec::new()));
        self.conds.insert(c.clone(), number);
        self.used.extend(c.signals());
        (c, number)
    }

    /// Whether `n` is a test of the state, alone or next to other signals in
    /// a concatenation, and not a value that happens to use it.
    fn is_test(&self, n: &Node) -> bool {
        let next_to_others = match n {
            Node::Op { op, args, .. } => match (&**op, args.as_slice()) {
                ("==" | "!=" | "==?" | "!=?", [x, y]) => match (&**x, &**y) {
                    (Node::Op { op, args, .. }, Node::Const(_)) if op == "{}" => {
                        args.iter().any(|a| self.reads(a) == (true, false))
                    }
                    _ => false,
                },
                _ => false,
            },
            _ => false,
        };
        next_to_others || self.reads(n) == (true, false)
    }

    /// The number of state `f`, for which all conditions are known by now.
    fn number(&mut self, f: &LogicVec) -> usize {
        if let Some(n) = self.numbers.get(f) {
            return *n;
        }
        let bits = SignalBits::new(self.st.sig, self.st.lsb, self.st.width);
        let known = Known::only(self.df, bits, f, self.needed());
        let n = self.known.len();
        self.known.push(known);
        self.numbers.insert(f.clone(), n);
        n
    }

    fn left(&mut self, (c, number): &Cond, f: usize) -> NodeRef {
        let Some(number) = number else {
            return c.clone();
        };
        let found = self.left.get(*number).and_then(|states| states.get(f));
        if let Some(Some(c)) = found {
            return c.clone();
        }
        let left = self.decide(c, f);
        if let Some(states) = self.left.get_mut(*number) {
            states.resize(states.len().max(f + 1), None);
            states[f] = Some(left.clone());
        }
        left
    }

    fn can_hold(&mut self, conds: &[Cond], f: &LogicVec) -> bool {
        let f = self.number(f);
        conds
            .iter()
            .all(|c| const_truth(&self.left(c, f)) != Some(false))
    }

    /// What is left of conditions in state `f`, or `None` when one of them
    /// does not hold.
    fn when(&mut self, conds: &[Cond], f: &LogicVec) -> Option<Vec<NodeRef>> {
        if !self.can_hold(conds, f) {
            return None;
        }
        let f = self.number(f);
        let left = conds.iter().map(|c| self.left(c, f));
        Some(left.filter(|c| const_truth(c).is_none()).collect())
    }

    fn decide(&mut self, n: &NodeRef, f: usize) -> NodeRef {
        if matches!(&**n, Node::Op { op, .. } if matches!(&**op, "!" | "&&" | "||")) {
            return rebuilt(n, |a| self.decide(a, f));
        }
        match self.known.get(f).and_then(|known| known.truth(n)) {
            Some(truth) => {
                self.tested = self.tested || self.is_test(n);
                bool_const(truth)
            }
            None => n.clone(),
        }
    }
}

/// What the conditions of a path say about the current state.
struct StateTest {
    /// The state is one of these; `None` when no condition says.
    allowed: Option<Vec<LogicVec>>,
    /// The state is none of these.
    excluded: Rc<HashSet<LogicVec>>,
}

impl StateTest {
    /// Takes the state tests out of `conds` and returns the others.
    fn split(&mut self, conds: Vec<NodeRef>, st: &Reg) -> Vec<NodeRef> {
        let mut rest = Vec::new();
        for c in conds {
            match state_test(&c, st) {
                Some((true, vs)) => {
                    self.allowed = Some(match self.allowed.take() {
                        Some(a) => a.into_iter().filter(|v| vs.contains(v)).collect(),
                        None => vs,
                    });
                }
                Some((false, vs)) => Rc::make_mut(&mut self.excluded).extend(vs),
                None => rest.push(c),
            }
        }
        rest
    }
}

/// State machines among the registers of `df`, but for those whose transitions
/// have more than four million conditions together.
pub fn state_machines(design: &Design, df: &Dataflow) -> Vec<StateMachine> {
    state_machines_of(design, df, &df.all_stored())
}

/// [`state_machines`] with the stored form of each register.
pub(crate) fn state_machines_of(
    design: &Design,
    df: &Dataflow,
    stored: &[Option<Stored>],
) -> Vec<StateMachine> {
    let deep = stored.iter().flatten().any(|s| s.value.is_deep());
    match deep {
        true => on_large_stack(|| machines(design, df, stored)),
        false => df.roomy(|| machines(design, df, stored)),
    }
}

fn machines(design: &Design, df: &Dataflow, above: &[Option<Stored>]) -> Vec<StateMachine> {
    // Everything but the asynchronous resets: a constant loaded under one
    // signal may be a synchronous reset or a real transition.
    let own = df.registers.iter().filter_map(|r| {
        let d = df.drivers.get(r.driver)?;
        let bits = SignalBits::new(d.signal, d.lsb, d.width);
        Some(Stored {
            value: df.loaded(d, r).clone(),
            nets: vec![Net { at: 0, bits }],
        })
    });
    let own: Vec<Stored> = own.collect();
    let nets = own.iter().chain(above.iter().flatten());
    let nets = nets.flat_map(|s| s.nets.iter().map(|n| n.bits.signal));
    let tested = tested_parts(design, df, nets);
    let find = |r: &Register, s: &Stored| -> Vec<StateMachine> {
        let mut out = Vec::new();
        for Net { at, bits } in &s.nets {
            let inside = |&(lsb, width): &(u32, u32)| {
                let end = lsb.saturating_add(width);
                (lsb, width) != (bits.lsb, bits.width)
                    && bits.lsb <= lsb
                    && end <= bits.lsb.saturating_add(bits.width)
            };
            let parts = tested.get(&bits.signal).into_iter().flatten().copied();
            let all = [(bits.lsb, bits.width)].into_iter();
            for (lsb, width) in all.chain(parts.filter(inside)) {
                let state = SignalBits::new(bits.signal, lsb, width);
                let at = at + (lsb - bits.lsb);
                out.extend(state_machine(design, df, r, &s.value, at, state));
            }
        }
        out
    };
    let mut out = Vec::new();
    for ((r, own), above) in df.registers.iter().zip(&own).zip(above) {
        let mut found = above.as_ref().map_or_else(Vec::new, |s| find(r, s));
        if found.is_empty() {
            found = find(r, own);
        }
        out.append(&mut found);
    }
    out
}

/// Constants that bits from `at` up of a register hold before the first clock
/// edge or load at an edge of a signal other than the clock.
fn loaded_at_once(df: &Dataflow, r: &Register, at: u32, width: u32) -> Vec<LogicVec> {
    let mut out = Vec::new();
    let mut add = |value: &Node, at: Option<u32>| {
        if let (Node::Const(v), Some(at)) = (value, at) {
            out.extend(constant_part(v, at, width));
        }
    };
    for reset in &r.other_resets {
        add(&reset.value, Some(at));
    }
    if let Some(d) = df.drivers.get(r.driver) {
        let (low, end) = (d.lsb + at, d.lsb + at + width);
        let initial = df.drivers_of(d.signal);
        let whole = |i: &&Driver| i.lsb <= low && end <= i.lsb.saturating_add(i.width);
        for i in initial
            .filter(|i| i.kind == DriverKind::Initial)
            .filter(whole)
        {
            add(&i.value, low.checked_sub(i.lsb));
        }
    }
    out
}

/// The state machine in some bits, which hold a register from bit `at` up,
/// if they are one. The register loads `value`.
fn state_machine(
    design: &Design,
    df: &Dataflow,
    r: &Register,
    value: &NodeRef,
    at: u32,
    state: SignalBits,
) -> Option<StateMachine> {
    let SignalBits {
        signal: state,
        lsb,
        width,
    } = state;
    let sig = design[state.instance()].signals.get(state.index())?;
    let part = part(&sig.ty, lsb, width)?;
    let st = Reg {
        sig: state,
        lsb,
        width,
        signed: part.signed,
        is_enum: !part.names.is_empty(),
    };
    let mut walk = Walk {
        st,
        df,
        value,
        through: 0,
        path: Vec::new(),
        facts: Vec::new(),
        allowed: None,
        excluded: HashSet::new(),
        order: Vec::new(),
        shared: None,
        out: Vec::new(),
        work: 0,
    };
    if !walk.leaves(value, at) {
        return None;
    }
    let reset = r
        .async_reset
        .as_ref()
        .or(r.sync_reset.as_ref())
        .and_then(|rs| match &*rs.value {
            Node::Const(v) => constant_part(v, at, width),
            _ => None,
        });
    let mut states = Vec::new();
    let mut seen = HashSet::new();
    for v in reset.iter().chain(&loaded_at_once(df, r, at, width)) {
        if seen.insert(v.clone()) {
            states.push(v.clone());
        }
    }
    let mut values = states.iter().chain(walk.out.iter().map(|leaf| &leaf.to));
    let first_value = values.next();
    if values.all(|v| Some(v) == first_value) {
        return None;
    }
    let st = &walk.st;
    let mut decided = States::new(st, df);
    let mut on_state = |leaf: &Leaf| {
        let mut conds = leaf.conds.iter().cloned();
        leaf.allowed.is_some() || conds.any(|c| decided.add(c).1.is_some())
    };
    if !walk.out.iter().any(&mut on_state) {
        return None;
    }
    let mut paths = Vec::new();
    for leaf in walk.out {
        let mut test = StateTest {
            allowed: leaf.allowed,
            excluded: leaf.excluded,
        };
        let conds = test.split(prune(leaf.conds), st);
        let conds: Vec<Cond> = conds.into_iter().map(|c| decided.add(c)).collect();
        paths.push((test, conds, leaf.to));
    }
    let tested = paths.iter().any(|(test, ..)| test.allowed.is_some());
    if !(tested || st.width > 1 || st.is_enum) {
        return None;
    }
    let numbered = decided.left.len();
    let tests = paths.iter().filter_map(|(test, ..)| test.allowed.as_ref());
    let values = tests.map(Vec::len).sum::<usize>() + paths.len() + 1;
    let reads = numbered > 0 && numbered.saturating_mul(values) <= DECIDED;
    if !tested && !reads {
        return None;
    }
    if !reads {
        let conds = paths.iter_mut().flat_map(|(_, conds, _)| conds);
        conds.for_each(|(_, number)| *number = None);
    }
    paths.retain_mut(|(test, conds, to)| {
        if let Some(allowed) = &mut test.allowed {
            allowed.retain(|f| decided.can_hold(conds, f));
            if allowed.is_empty() {
                return false;
            }
        }
        if seen.insert(to.clone()) {
            states.push(to.clone());
        }
        true
    });
    if states.len() < 2 {
        return None;
    }
    let first = usize::from(reset.is_some());
    states[first..].sort_by_key(|v| v.to_biguint());
    let mut transitions = Vec::new();
    let mut listed = 0;
    for (test, conds, to) in paths {
        let from: Vec<&LogicVec> = match &test.allowed {
            Some(a) => a.iter().collect(),
            None => states.iter().collect(),
        };
        for f in from {
            if *f == to || test.excluded.contains(f) || !seen.contains(f) {
                continue;
            }
            if let Some(when) = decided.when(&conds, f) {
                listed += when.len();
                if listed > LISTED {
                    return None;
                }
                transitions.push(Transition {
                    source: f.clone(),
                    target: to.clone(),
                    when,
                });
            }
        }
    }
    if !tested && !decided.tested {
        return None;
    }
    Some(StateMachine {
        signal: state,
        lsb,
        width,
        reset,
        states,
        transitions,
    })
}

impl StateMachine {
    /// Name of a state: its enum constant when the state has an enum type,
    /// otherwise its value.
    pub fn state_name(&self, design: &Design, v: &LogicVec) -> String {
        self.state_names(design)(v)
    }

    /// [`StateMachine::state_name`] for many states.
    pub fn state_names<'d>(&self, design: &'d Design) -> impl Fn(&LogicVec) -> String + 'd {
        let signals = &design[self.signal.instance()].signals;
        let signal = signals.get(self.signal.index());
        let names = signal.and_then(|s| part(&s.ty, self.lsb, self.width));
        let mut known: HashMap<LogicVec, &'d str> = HashMap::new();
        for (name, value) in names.map_or(&[][..], |p| p.names) {
            if let Some(value) = norm(value, self.width) {
                known.entry(value).or_insert(name);
            }
        }
        move |v| match known.get(v) {
            Some(name) => name.to_string(),
            None => Value::Logic(v.clone()).display(),
        }
    }

    fn conds_text(&self, design: &Design, t: &Transition) -> String {
        let parts: Vec<String> = t.when.iter().map(|c| node_text(design, c)).collect();
        parts.join(" && ")
    }
}

/// Readable listing of state machines: states, reset state and
/// transitions.
pub fn fsm_text(design: &Design, fsms: &[StateMachine]) -> String {
    let mut out = String::new();
    for m in fsms {
        let name = m.state_names(design);
        let states: Vec<String> = m.states.iter().map(&name).collect();
        let _ = write!(
            out,
            "{}: states {}",
            signal_name(design, m.signal, m.lsb, m.width),
            states.join(", ")
        );
        if let Some(r) = &m.reset {
            let _ = write!(out, ", reset {}", name(r));
        }
        out.push('\n');
        let mut rest = m.transitions.as_slice();
        while let Some(t) = rest.first() {
            let n = rest
                .iter()
                .take_while(|u| u.target == t.target && u.when == t.when)
                .count();
            let from: Vec<String> = rest[..n].iter().map(|u| name(&u.source)).collect();
            let _ = write!(out, "  {} -> {}", from.join(", "), name(&t.target));
            if !t.when.is_empty() {
                let _ = write!(out, " when {}", m.conds_text(design, t));
            }
            out.push('\n');
            rest = &rest[n..];
        }
    }
    out
}

fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Graphviz digraph with one cluster per state machine. The reset state
/// has a double outline.
pub fn fsm_dot(design: &Design, fsms: &[StateMachine]) -> String {
    let mut out = String::from("digraph fsm {\n  node [shape=ellipse];\n");
    for (i, m) in fsms.iter().enumerate() {
        let _ = writeln!(
            out,
            "  subgraph cluster_{i} {{\n    label={};",
            quote(&signal_name(design, m.signal, m.lsb, m.width))
        );
        let name = m.state_names(design);
        let places = m.states.iter().enumerate().map(|(j, s)| (s, j));
        let places: HashMap<&LogicVec, usize> = places.collect();
        for (j, s) in m.states.iter().enumerate() {
            let shape = if m.reset.as_ref() == Some(s) {
                " peripheries=2"
            } else {
                ""
            };
            let _ = writeln!(out, "    s{i}_{j} [label={}{shape}];", quote(&name(s)));
        }
        for t in &m.transitions {
            let (Some(a), Some(b)) = (places.get(&t.source), places.get(&t.target)) else {
                continue;
            };
            let label = m.conds_text(design, t);
            if label.is_empty() {
                let _ = writeln!(out, "    s{i}_{a} -> s{i}_{b};");
            } else {
                let _ = writeln!(out, "    s{i}_{a} -> s{i}_{b} [label={}];", quote(&label));
            }
        }
        out.push_str("  }\n");
    }
    out.push_str("}\n");
    out
}
