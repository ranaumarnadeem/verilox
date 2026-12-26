// SPDX-License-Identifier: Apache-2.0
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write;

use verilox_const::LogicVec;
use verilox_elab::{Base, Design, SignalId, Ty, Value};

use crate::dataflow::{Dataflow, DriverKind, Register};
use crate::node::{node_text, signal_name, total_width, Node};

/// One transition of a state machine.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Transition {
    /// State it leaves.
    pub source: LogicVec,
    /// State it enters.
    pub target: LogicVec,
    /// Conditions besides the current state, all of which must hold.
    pub when: Vec<Node>,
}

/// A register whose next value is a constant chosen by testing its own
/// value.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct StateMachine {
    /// The signal that holds the state.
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
    path: Vec<Node>,
    to: Option<LogicVec>,
}

/// What a condition says about the state: it is one of the values
/// (`true`) or none of them (`false`).
fn state_test(n: &Node, st: &Reg) -> Option<(bool, Vec<LogicVec>)> {
    let Node::Op { op, args } = n else {
        let one = || LogicVec::from_u64(1, 1, false);
        return (st.is_enum && st.is(n) && st.width == 1).then(|| (true, vec![one()]));
    };
    match (op.as_str(), args.as_slice()) {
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
            let v = match (x, y) {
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

fn conjuncts(n: Node, out: &mut Vec<Node>) {
    match n {
        Node::Op { op, args } if op == "&&" && args.len() == 2 => {
            for a in args {
                conjuncts(a, out);
            }
        }
        other => out.push(other),
    }
}

fn bool_const(b: bool) -> Node {
    Node::Const(LogicVec::from_u64(1, u64::from(b), false))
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
        Node::Op { op, args } => {
            matches!(
                op.as_str(),
                "!" | "&&"
                    | "||"
                    | "=="
                    | "!="
                    | "==="
                    | "!=="
                    | "==?"
                    | "!=?"
                    | "<"
                    | "<="
                    | ">"
                    | ">="
            ) || (args.len() == 1 && matches!(op.as_str(), "&" | "|" | "^" | "~&" | "~|" | "~^"))
        }
        _ => false,
    }
}

/// Whether the value is unsigned whatever the declarations say, so it
/// zero-extends in a comparison.
fn surely_unsigned(n: &Node) -> bool {
    match n {
        Node::Slice { .. } => true,
        Node::Const(v) => !v.is_signed(),
        Node::Op { args, .. } if args.len() == 1 => is_bool(n),
        Node::Op { op, .. } => matches!(
            op.as_str(),
            "&&" | "||" | "==" | "!=" | "===" | "!==" | "==?" | "!=?" | "<" | "<=" | ">" | ">="
        ),
        _ => false,
    }
}

/// An operand of a value operator: simplified only when one bit wide, where
/// its value is its truth.
fn operand(n: &Node) -> Node {
    if is_bool(n) {
        simplify(n)
    } else {
        n.clone()
    }
}

fn op2(op: &str, a: Node, b: Node) -> Node {
    Node::Op {
        op: op.into(),
        args: vec![a, b],
    }
}

/// `!n`, with double negation removed and `||` distributed so that the
/// result splits into conjuncts.
fn negate(n: Node) -> Node {
    match n {
        Node::Const(ref v) => match v.to_bool() {
            Some(b) => bool_const(!b),
            None => Node::Op {
                op: "!".into(),
                args: vec![n],
            },
        },
        Node::Op { op, mut args } if op == "!" && args.len() == 1 => match args.pop() {
            Some(a) if is_bool(&a) => a,
            Some(a) => Node::Op {
                op: "!".into(),
                args: vec![Node::Op {
                    op: "!".into(),
                    args: vec![a],
                }],
            },
            None => bool_const(false),
        },
        Node::Op { op, mut args } if op == "||" && args.len() == 2 => {
            let b = args.pop().map(negate);
            let a = args.pop().map(negate);
            match (a, b) {
                (Some(a), Some(b)) => op2("&&", a, b),
                _ => bool_const(false),
            }
        }
        other => Node::Op {
            op: "!".into(),
            args: vec![other],
        },
    }
}

/// Simplifies a condition without changing its truth. Also keeps the
/// value of a one-bit expression.
fn simplify(n: &Node) -> Node {
    let Node::Op { op, args } = n else {
        return n.clone();
    };
    match (op.as_str(), args.as_slice()) {
        ("!", [a]) => negate(simplify(a)),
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
                _ if logical => op2(if and { "&&" } else { "||" }, a, b),
                _ => op2(op, a, b),
            }
        }
        ("==" | "!=", [a, b]) => {
            let (a, b) = (operand(a), operand(b));
            let (k, other) = match (&a, &b) {
                (Node::Const(k), o) | (o, Node::Const(k)) if is_bool(o) => (k, o.clone()),
                _ => return op2(op, a, b),
            };
            // A signed one-bit value equal to a wider signed 1 would need
            // to sign-extend to 1, which it never does.
            let one_ok = k.width() == 1 || !k.is_signed() || surely_unsigned(&other);
            match (k.to_u64().filter(|&v| v == 0 || one_ok), op == "==") {
                (Some(1), true) | (Some(0), false) => other,
                (Some(0), true) | (Some(1), false) => negate(other),
                _ => op2(op, a, b),
            }
        }
        _ => n.clone(),
    }
}

fn known(c: &Node, facts: &[(Node, bool)]) -> Option<bool> {
    if let Some(b) = const_truth(c) {
        return Some(b);
    }
    if let Some((_, v)) = facts.iter().find(|(f, _)| f == c) {
        return Some(*v);
    }
    let Node::Op { op, args } = c else {
        return None;
    };
    match (op.as_str(), args.as_slice()) {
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

fn assume(c: &Node, value: bool, facts: &mut Vec<(Node, bool)>) {
    if let Node::Op { op, args } = c {
        match (op.as_str(), args.as_slice()) {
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

/// Replaces the parts of a condition that `facts` decide by constants.
fn reduce(c: &Node, facts: &[(Node, bool)]) -> Node {
    if let Some(v) = known(c, facts) {
        return bool_const(v);
    }
    match c {
        Node::Op { op, args } if matches!(op.as_str(), "!" | "&&" | "||") => simplify(&Node::Op {
            op: op.clone(),
            args: args.iter().map(|a| reduce(a, facts)).collect(),
        }),
        _ => c.clone(),
    }
}

/// Paths longer than this are only deduplicated: reducing each condition by
/// all others is quadratic.
const PRUNE_LIMIT: usize = 64;

/// Reduces each condition of a path by the others and drops those that
/// become true. Each condition is reduced only by conditions that are kept
/// or not yet visited, so the kept ones still imply every dropped one.
fn prune(path: Vec<Node>) -> Vec<Node> {
    let mut out: Vec<Node> = Vec::new();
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
        conjuncts(r, &mut parts);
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
    path: Vec<Node>,
    facts: Vec<(Node, bool)>,
    out: Vec<Leaf>,
}

impl Walk<'_> {
    fn enter(&mut self, c: Node, value: bool) {
        assume(&c, value, &mut self.facts);
        let c = if value { c } else { negate(c) };
        conjuncts(c, &mut self.path);
    }

    /// Collects the leaves of a next-state value, whose bits from `at` up
    /// are the state. Returns `false` when a leaf is neither a constant nor
    /// the state itself.
    fn leaves(&mut self, n: &Node, at: u32) -> bool {
        let end = at.saturating_add(self.st.width);
        match n {
            Node::Const(v) => {
                let bits = v
                    .resize(v.width().max(end))
                    .part_select(Some(i64::from(at)), self.st.width);
                self.out.push(Leaf {
                    path: self.path.clone(),
                    to: norm(&bits, self.st.width),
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
            Node::Op { op, args } if op == "{}" => {
                let mut low = 0u32;
                for a in args.iter().rev() {
                    let Some(w) = width_of(a) else {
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
            } => {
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
            _ => false,
        }
    }
}

/// Bits of a value whose text alone says how many it has.
fn width_of(n: &Node) -> Option<u32> {
    match n {
        Node::Const(v) => Some(v.width()),
        Node::Signal { width, .. }
        | Node::Dynamic { width, .. }
        | Node::Select { width, .. }
        | Node::Slice { width, .. } => Some(*width),
        Node::Mux {
            then_value,
            else_value,
            ..
        } => width_of(then_value).or_else(|| width_of(else_value)),
        Node::Op { op, args } if op == "{}" => args
            .iter()
            .try_fold(0u32, |w, a| Some(w.saturating_add(width_of(a)?))),
        _ => None,
    }
}

/// The value that the bits of a combinational signal come from, and where in
/// it they start, as in the two-process style with `state <= next_state`.
fn next_value(df: &Dataflow, sig: SignalId, lsb: u32, width: u32) -> Option<(&Node, u32)> {
    let end = lsb.saturating_add(width);
    let mut drivers = df
        .drivers_of(sig)
        .filter(|d| d.lsb < end && lsb < d.lsb.saturating_add(d.width));
    let d = drivers.next()?;
    let alone = drivers.next().is_none();
    let whole = d.lsb <= lsb && end <= d.lsb.saturating_add(d.width);
    (alone && whole && d.kind == DriverKind::Comb).then(|| (&d.value, lsb - d.lsb))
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
fn tested_parts(design: &Design, df: &Dataflow) -> HashMap<SignalId, BTreeSet<(u32, u32)>> {
    let mut out: HashMap<SignalId, BTreeSet<(u32, u32)>> = HashMap::new();
    for r in &df.registers {
        let sig = df.drivers[r.driver].signal;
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
    let mut test = |n: &Node| {
        let Node::Op { op, args } = n else { return };
        if !matches!(op.as_str(), "==" | "===" | "!=" | "!==") {
            return;
        }
        if let [Node::Signal { signal, lsb, width }, Node::Const(_)]
        | [Node::Const(_), Node::Signal { signal, lsb, width }] = args.as_slice()
        {
            if let Some(parts) = out.get_mut(signal) {
                parts.insert((*lsb, *width));
            }
        }
    };
    for d in &df.drivers {
        d.value.visit(&mut test);
    }
    out
}

/// A condition with its tests on the state decided for state `f`.
fn in_state(n: &Node, st: &Reg, f: &LogicVec) -> Node {
    if let Some((pos, vs)) = state_test(n, st) {
        return bool_const(pos == vs.contains(f));
    }
    match n {
        Node::Op { op, args } if matches!(op.as_str(), "!" | "&&" | "||") => simplify(&Node::Op {
            op: op.clone(),
            args: args.iter().map(|a| in_state(a, st, f)).collect(),
        }),
        _ => n.clone(),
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
    fn split(&mut self, conds: Vec<Node>, st: &Reg) -> Vec<Node> {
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
    let mut out = Vec::new();
    let tested = tested_parts(design, df);
    for r in &df.registers {
        let d = &df.drivers[r.driver];
        let inside = |&(lsb, width): &(u32, u32)| {
            let end = lsb.saturating_add(width);
            (lsb, width) != (d.lsb, d.width) && d.lsb <= lsb && end <= d.lsb.saturating_add(d.width)
        };
        let parts = tested.get(&d.signal).into_iter().flatten().copied();
        let ranges = [(d.lsb, d.width)].into_iter().chain(parts.filter(inside));
        out.extend(ranges.filter_map(|(lsb, width)| state_machine(design, df, r, lsb, width)));
    }
    out
}

/// The state machine in bits `lsb..lsb + width` of a register, if they are
/// one.
fn state_machine(
    design: &Design,
    df: &Dataflow,
    r: &Register,
    lsb: u32,
    width: u32,
) -> Option<StateMachine> {
    let d = &df.drivers[r.driver];
    let state = d.signal;
    let sig = design[state.instance()].signals.get(state.index())?;
    let part = part(&sig.ty, lsb, width)?;
    let at = lsb - d.lsb;
    // Everything but the asynchronous reset: a constant loaded under one
    // signal may be a synchronous reset or a real transition.
    let value = match (&r.async_reset, &d.value) {
        (
            Some(_),
            Node::Mux {
                else_value: els, ..
            },
        ) => els,
        _ => &d.value,
    };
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
        .and_then(|rs| match &rs.value {
            Node::Const(v) => {
                let v = v.resize(v.width().max(at.saturating_add(width)));
                norm(&v.part_select(Some(i64::from(at)), width), width)
            }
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
