// SPDX-License-Identifier: Apache-2.0
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write;

use verilox_const::LogicVec;
use verilox_elab::{Base, Design, SignalId, Ty, Value};
use verilox_span::internal::on_large_stack;

use crate::dataflow::{Dataflow, DriverKind, Register};
use crate::node::{is_operator, node_text, signal_name, total_width, Node, NodeRef, LARGE};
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
    /// Every state the register can hold: the reset state and every target.
    pub states: Vec<LogicVec>,
    /// Transitions in priority order. Staying in a state is not listed.
    pub transitions: Vec<Transition>,
}

struct Leaf {
    path: Vec<NodeRef>,
    to: Option<LogicVec>,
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
        ("!", [a]) if is_bool(a) => known(a, facts).map(|v| !v),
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
            ("!", [a]) if is_bool(a) => return assume(a, !value, facts),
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
fn prune(path: Vec<NodeRef>) -> Vec<NodeRef> {
    let mut out: Vec<NodeRef> = Vec::new();
    for (i, c) in path.iter().enumerate() {
        let mut facts = Vec::new();
        if path.len() <= PRUNE_LIMIT {
            for p in out.iter().chain(&path[i + 1..]) {
                assume(p, true, &mut facts);
            }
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

struct Walk<'a> {
    st: Reg,
    df: &'a Dataflow,
    through: bool,
    path: Vec<NodeRef>,
    facts: Vec<(NodeRef, bool)>,
    out: Vec<Leaf>,
}

impl Walk<'_> {
    fn enter(&mut self, c: NodeRef, value: bool) {
        assume(&c, value, &mut self.facts);
        let c = if value { c } else { negate(&c) };
        conjuncts(&c, &mut self.path);
    }

    /// Collects the leaves of a next-state value, whose bits from `at` up
    /// are the state. Returns `false` when a leaf is neither a constant nor
    /// the state itself.
    fn leaves(&mut self, n: &Node, at: u32) -> bool {
        let end = at.saturating_add(self.st.width);
        // The walk follows every path.
        if n.size() > LARGE {
            return false;
        }
        match n {
            Node::Const(v) => {
                self.out.push(Leaf {
                    path: self.path.clone(),
                    to: constant_part(v, at, self.st.width),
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
            } if !self.through => {
                match next_value(self.df, *sig, lsb.saturating_add(at), self.st.width) {
                    Some((v, at)) => {
                        self.through = true;
                        let ok = self.leaves(v, at);
                        self.through = false;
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
                    let none = Node::Const(LogicVec::zeros(end));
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

    fn choice(&mut self, cond: &NodeRef, then: &Node, els: &Node, at: u32) -> bool {
        let c = simplify(cond);
        match known(&c, &self.facts) {
            Some(true) => return self.leaves(then, at),
            Some(false) => return self.leaves(els, at),
            None => {}
        }
        let (p, f) = (self.path.len(), self.facts.len());
        self.enter(c.clone(), true);
        let a = self.leaves(then, at);
        self.path.truncate(p);
        self.facts.truncate(f);
        if !a {
            return false;
        }
        self.enter(c, false);
        let b = self.leaves(els, at);
        self.path.truncate(p);
        self.facts.truncate(f);
        b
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
    let mut inner = ty
        .packed
        .iter()
        .skip(1)
        .rev()
        .scan(element, |size, (l, r)| {
            let count = u32::try_from(l.abs_diff(*r)).unwrap_or(u32::MAX);
            *size = size.saturating_mul(count.saturating_add(1));
            Some(*size)
        });
    if inner.any(|size| width == size && at.checked_rem(size) == Some(0)) {
        return Some(named(false));
    }
    if !matches!(ty.base, Base::Enum | Base::Struct | Base::Union) {
        return None;
    }
    let at = at.checked_rem(element)?;
    if at == 0 && width == element {
        return Some(named(false));
    }
    let end = at.checked_add(width)?;
    ty.members
        .iter()
        .filter(|m| m.offset <= at && end <= m.offset.saturating_add(total_width(&m.ty)))
        .find_map(|m| part(&m.ty, at - m.offset, width))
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
        if ty.is_some_and(|t| !t.members.is_empty() || !t.unpacked.is_empty()) {
            out.entry(sig).or_default();
        }
    }
    if out.is_empty() {
        return out;
    }
    let mut readers: Vec<usize> = out
        .keys()
        .flat_map(|sig| df.reader_indexes(*sig))
        .copied()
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

/// A condition with its tests on the state decided for state `f`.
fn in_state(n: &NodeRef, st: &Reg, f: &LogicVec) -> NodeRef {
    match state_test(n, st) {
        Some((pos, vs)) => bool_const(pos == vs.contains(f)),
        None => rebuilt(n, |a| in_state(a, st, f)),
    }
}

/// What the conditions of a path say about the current state.
#[derive(Default)]
struct StateTest {
    /// The state is one of these; `None` when no condition says.
    allowed: Option<Vec<LogicVec>>,
    /// The state is none of these.
    excluded: HashSet<LogicVec>,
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
                Some((false, vs)) => self.excluded.extend(vs),
                None => rest.push(c),
            }
        }
        rest
    }
}

/// State machines among the registers of `df`.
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
        let mut found = find(r, own);
        if let (true, Some(above)) = (found.is_empty(), above) {
            found = find(r, above);
        }
        out.append(&mut found);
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
        through: false,
        path: Vec::new(),
        facts: Vec::new(),
        out: Vec::new(),
    };
    if !walk.leaves(value, at) {
        return None;
    }
    let found = walk.out;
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
    if let Some(v) = &reset {
        seen.insert(v.clone());
        states.push(v.clone());
    }
    let mut tested = false;
    let mut paths = Vec::new();
    for leaf in found {
        let Some(to) = leaf.to else { continue };
        let mut test = StateTest::default();
        let rest = test.split(leaf.path, &walk.st);
        let conds = test.split(prune(rest), &walk.st);
        tested |= test.allowed.is_some();
        if test.allowed.as_ref().is_some_and(Vec::is_empty) {
            continue;
        }
        if seen.insert(to.clone()) {
            states.push(to.clone());
        }
        paths.push((test, conds, to));
    }
    if !tested || states.len() < 2 {
        return None;
    }
    let first = usize::from(reset.is_some());
    states[first..].sort_by_key(|v| v.to_biguint());
    let mut transitions = Vec::new();
    for (test, conds, to) in paths {
        let from: Vec<&LogicVec> = match &test.allowed {
            Some(a) => a.iter().collect(),
            None => states.iter().collect(),
        };
        for f in from {
            if *f == to || test.excluded.contains(f) || !seen.contains(f) {
                continue;
            }
            let mut kept = Vec::new();
            let mut possible = true;
            for c in &conds {
                let c = in_state(c, &walk.st, f);
                match const_truth(&c) {
                    Some(true) => {}
                    Some(false) => possible = false,
                    None => kept.push(c),
                }
            }
            if possible {
                transitions.push(Transition {
                    source: f.clone(),
                    target: to.clone(),
                    when: kept,
                });
            }
        }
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
        let named = design[self.signal.instance()]
            .signals
            .get(self.signal.index())
            .and_then(|s| part(&s.ty, self.lsb, self.width))
            .and_then(|p| {
                p.names
                    .iter()
                    .find(|(_, e)| norm(e, self.width).as_ref() == Some(v))
            });
        match named {
            Some((name, _)) => name.clone(),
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
        let name = |v: &LogicVec| m.state_name(design, v);
        let states: Vec<String> = m.states.iter().map(name).collect();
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
        for (j, s) in m.states.iter().enumerate() {
            let shape = if m.reset.as_ref() == Some(s) {
                " peripheries=2"
            } else {
                ""
            };
            let _ = writeln!(
                out,
                "    s{i}_{j} [label={}{shape}];",
                quote(&m.state_name(design, s))
            );
        }
        for t in &m.transitions {
            let (Some(a), Some(b)) = (
                m.states.iter().position(|s| *s == t.source),
                m.states.iter().position(|s| *s == t.target),
            ) else {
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
