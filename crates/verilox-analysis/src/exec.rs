// SPDX-License-Identifier: Apache-2.0
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use verilox_elab::ir::{self, CaseItem, CaseKind, ExprKind, Qualifier, Stmt};
use verilox_elab::SignalId;

use crate::node::Node;

/// A variable whose value a process tracks.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Key {
    Sig(SignalId),
    Local(String),
}

/// Bits `lsb..lsb + width` of a variable and their value, shared between
/// the states a branch copies.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Seg {
    pub lsb: u32,
    pub width: u32,
    pub node: Rc<Node>,
}

type State = BTreeMap<Key, Vec<Seg>>;

/// A write through a run-time index, such as `mem[addr] <= data`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MemWrite {
    pub sig: SignalId,
    pub addr: Node,
    pub data: Node,
    pub conds: Vec<Node>,
}

/// What a process does: the final value of every bit range it assigns.
pub(crate) struct Outcome {
    pub values: Vec<(SignalId, Seg)>,
    pub mem_writes: Vec<MemWrite>,
    pub task_args: Vec<Node>,
    /// Every signal the process reads, including values it wrote first.
    pub reads: BTreeSet<SignalId>,
}

pub(crate) fn slice(node: Node, off: u32, width: u32, total: u32) -> Node {
    if off == 0 && width >= total {
        return node;
    }
    match node {
        Node::Slice { base, lsb, .. } => Node::Slice {
            base,
            lsb: lsb.saturating_add(off),
            width,
        },
        Node::Const(v) => Node::Const(v.part_select(Some(i64::from(off)), width)),
        other => Node::Slice {
            base: Box::new(other),
            lsb: off,
            width,
        },
    }
}

fn not(c: Node) -> Node {
    fold(Node::Op {
        op: "!".into(),
        args: vec![c],
    })
}

fn truth(n: &Node) -> Option<bool> {
    match n {
        Node::Const(v) => v.to_bool(),
        _ => None,
    }
}

fn bit(b: bool) -> Node {
    Node::Const(verilox_const::LogicVec::from_u64(1, u64::from(b), false))
}

/// Simplifies conditions on constants, such as those parameters produce.
fn fold(n: Node) -> Node {
    match n {
        Node::Mux {
            cond,
            then,
            els,
            parallel,
        } => match truth(&cond) {
            Some(true) => *then,
            Some(false) => *els,
            None => Node::Mux {
                cond,
                then,
                els,
                parallel,
            },
        },
        Node::Op { op, args } => {
            let truths: Vec<Option<bool>> = args.iter().map(truth).collect();
            match op.as_str() {
                "!" if truths.len() == 1 => match truths[0] {
                    Some(b) => bit(!b),
                    None => Node::Op { op, args },
                },
                "&&" if truths.contains(&Some(false)) => bit(false),
                "||" if truths.contains(&Some(true)) => bit(true),
                _ if args.len() == 2 => match (&args[0], &args[1]) {
                    (Node::Const(a), Node::Const(b)) => {
                        let v = match op.as_str() {
                            "==" => Some(a.logic_eq(b)),
                            "!=" => Some(a.logic_ne(b)),
                            "===" => Some(a.case_eq(b)),
                            "!==" => Some(a.case_ne(b)),
                            "==?" => Some(a.wildcard_eq(b)),
                            "!=?" => Some(a.wildcard_ne(b)),
                            "<" => Some(a.lt(b)),
                            "<=" => Some(a.le(b)),
                            ">" => Some(a.gt(b)),
                            ">=" => Some(a.ge(b)),
                            "&&" => Some(a.logical_and(b)),
                            "||" => Some(a.logical_or(b)),
                            _ => None,
                        };
                        match v {
                            Some(v) => Node::Const(v),
                            None => Node::Op { op, args },
                        }
                    }
                    _ => Node::Op { op, args },
                },
                "&&" | "||" if truths.iter().all(|t| t.is_some()) => {
                    bit(truths.iter().flatten().fold(op == "&&", |acc, &t| {
                        if op == "&&" {
                            acc && t
                        } else {
                            acc || t
                        }
                    }))
                }
                _ => Node::Op { op, args },
            }
        }
        other => other,
    }
}

/// Whether constant labels cover every value of a `width`-bit selector.
fn covers_all(labels: &[&ir::Expr], width: u32) -> bool {
    if width == 0 || width > 16 {
        return false;
    }
    let mut seen = BTreeSet::new();
    for l in labels {
        let ExprKind::Const(v) = &l.kind else {
            return false;
        };
        if !v.is_known() {
            return false;
        }
        if let Some(x) = v.resize(width).with_signed(false).to_u64() {
            seen.insert(x);
        }
    }
    seen.len() as u64 == 1u64 << width
}

/// Value of an expression read outside any process.
pub(crate) fn pure(e: &ir::Expr) -> Node {
    Exec::default().eval(e)
}

/// Runs a process symbolically.
pub(crate) fn run(p: &ir::Process) -> Outcome {
    let mut ex = Exec::default();
    ex.stmt(&p.body);
    let mut keys: Vec<Key> = ex.blk.keys().chain(ex.nba.keys()).cloned().collect();
    keys.sort();
    keys.dedup();
    let mut values = Vec::new();
    for key in keys {
        let Key::Sig(sig) = key else { continue };
        let mut state = State::new();
        for s in ex.blk.get(&key).into_iter().flatten() {
            write(
                &mut state,
                key.clone(),
                s.lsb,
                s.width,
                Node::clone(&s.node),
            );
        }
        for s in ex.nba.get(&key).into_iter().flatten() {
            write(
                &mut state,
                key.clone(),
                s.lsb,
                s.width,
                Node::clone(&s.node),
            );
        }
        for s in state.remove(&key).unwrap_or_default() {
            values.push((sig, s));
        }
    }
    Outcome {
        values,
        mem_writes: ex.mem,
        task_args: ex.tasks,
        reads: ex.reads,
    }
}

/// Most nodes a stored value keeps. A value that reads a variable twice per
/// step grows exponentially (a CRC loop doubles it every iteration); past
/// this it becomes `Unknown` over the bit ranges it reads, which keeps its
/// dependencies, and over `hold` or a `z` constant when it has them.
const MAX_NODES: usize = 1 << 16;

fn over(n: &Node, count: &mut usize) -> bool {
    *count += 1;
    if *count > MAX_NODES {
        return true;
    }
    match n {
        Node::Const(_) | Node::Signal { .. } | Node::Hold => false,
        Node::Dynamic { index, .. } => over(index, count),
        Node::Op { args, .. } | Node::Unknown(args) => args.iter().any(|a| over(a, count)),
        Node::Slice { base, .. } => over(base, count),
        Node::Mux {
            cond, then, els, ..
        } => over(cond, count) || over(then, count) || over(els, count),
    }
}

fn cap(node: Node) -> Node {
    if !over(&node, &mut 0) {
        return node;
    }
    unknown_over(&[&node])
}

/// `Unknown` over the bit ranges `nodes` read, in order, then `hold` and
/// the first `z` constant when they have them.
fn unknown_over(nodes: &[&Node]) -> Node {
    let mut leaves: Vec<Node> = Vec::new();
    let mut ranges = BTreeSet::new();
    let mut hold = false;
    let mut z = None;
    let mut leaf = |n: &Node| match n {
        Node::Signal { sig, lsb, width } => {
            if ranges.insert((*sig, *lsb, *width)) {
                leaves.push(n.clone());
            }
        }
        Node::Dynamic { sig, .. } => {
            if ranges.insert((*sig, 0, u32::MAX)) {
                leaves.push(Node::Signal {
                    sig: *sig,
                    lsb: 0,
                    width: u32::MAX,
                });
            }
        }
        Node::Hold => hold = true,
        Node::Const(_) if z.is_none() && n.has_z() => z = Some(n.clone()),
        _ => {}
    };
    for n in nodes {
        n.visit(&mut leaf);
    }
    if hold {
        leaves.push(Node::Hold);
    }
    leaves.extend(z);
    Node::Unknown(leaves)
}

fn write(state: &mut State, key: Key, lsb: u32, width: u32, node: Node) {
    let node = Rc::new(cap(node));
    let segs = state.entry(key).or_default();
    let hi = lsb.saturating_add(width);
    let mut out = Vec::with_capacity(segs.len() + 2);
    for s in segs.drain(..) {
        let s_hi = s.lsb.saturating_add(s.width);
        if s_hi <= lsb || s.lsb >= hi {
            out.push(s);
            continue;
        }
        if s.lsb < lsb {
            out.push(Seg {
                lsb: s.lsb,
                width: lsb - s.lsb,
                node: Rc::new(slice(Node::clone(&s.node), 0, lsb - s.lsb, s.width)),
            });
        }
        if s_hi > hi {
            out.push(Seg {
                lsb: hi,
                width: s_hi - hi,
                node: Rc::new(slice(
                    Rc::unwrap_or_clone(s.node),
                    hi - s.lsb,
                    s_hi - hi,
                    s.width,
                )),
            });
        }
    }
    out.push(Seg { lsb, width, node });
    out.sort_by_key(|s| s.lsb);
    *segs = out;
}

/// Bits of a variable for a merge: a whole segment's value, or a slice of
/// one.
enum Part<'a> {
    /// From the state before the branch, which the merge keeps.
    Before(&'a Rc<Node>),
    /// Taken out of a branch state.
    Taken(Rc<Node>),
    Sliced(Node),
}

impl Part<'_> {
    fn node(&self) -> &Node {
        match self {
            Part::Before(n) => n,
            Part::Taken(n) => n,
            Part::Sliced(n) => n,
        }
    }

    fn whole(&self) -> Option<&Rc<Node>> {
        match self {
            Part::Before(n) => Some(n),
            Part::Taken(n) => Some(n),
            Part::Sliced(_) => None,
        }
    }

    fn same(&self, other: &Part) -> bool {
        match (self.whole(), other.whole()) {
            (Some(x), Some(y)) if Rc::ptr_eq(x, y) => true,
            _ => self.node() == other.node(),
        }
    }

    fn into_shared(self) -> Rc<Node> {
        match self {
            Part::Before(n) => Rc::clone(n),
            Part::Taken(n) => n,
            Part::Sliced(n) => Rc::new(n),
        }
    }

    fn into_node(self) -> Node {
        match self {
            Part::Before(n) => Node::clone(n),
            Part::Taken(n) => Rc::unwrap_or_clone(n),
            Part::Sliced(n) => n,
        }
    }
}

/// The segment holding bits `lo..hi`, if any, and whether it is exactly
/// those bits.
fn covering(segs: &[Seg], lo: u32, hi: u32) -> Option<(usize, bool)> {
    let i = segs
        .iter()
        .position(|s| s.lsb <= lo && s.lsb.saturating_add(s.width) >= hi)?;
    Some((i, lo == segs[i].lsb && hi - lo >= segs[i].width))
}

fn sliced(seg: &Seg, lo: u32, hi: u32) -> Node {
    slice(Node::clone(&seg.node), lo - seg.lsb, hi - lo, seg.width)
}

fn before<'a>(pre: Option<&'a Vec<Seg>>, lo: u32, hi: u32) -> Option<Part<'a>> {
    let segs = pre?;
    let (i, whole) = covering(segs, lo, hi)?;
    Some(match whole {
        true => Part::Before(&segs[i].node),
        false => Part::Sliced(sliced(&segs[i], lo, hi)),
    })
}

/// Bits `lo..hi` of a branch's segments. Windows never overlap, so a
/// segment taken whole is not needed again.
fn take(segs: &mut [Seg], lo: u32, hi: u32, hole: &Rc<Node>) -> Option<Part<'static>> {
    let (i, whole) = covering(segs, lo, hi)?;
    Some(match whole {
        true => Part::Taken(std::mem::replace(&mut segs[i].node, Rc::clone(hole))),
        false => Part::Sliced(sliced(&segs[i], lo, hi)),
    })
}

/// `cond ? x : y`, `Hold` for a missing side, capped like a written value
/// without copying sides that the cap would drop.
fn mux(cond: &Node, x: Option<Part>, y: Option<Part>, parallel: bool) -> Rc<Node> {
    let hold = Node::Hold;
    let xn = x.as_ref().map_or(&hold, Part::node);
    let yn = y.as_ref().map_or(&hold, Part::node);
    let mut count = 1;
    if over(cond, &mut count) || over(xn, &mut count) || over(yn, &mut count) {
        return Rc::new(unknown_over(&[cond, xn, yn]));
    }
    Rc::new(Node::Mux {
        cond: Box::new(cond.clone()),
        then: Box::new(x.map_or(Node::Hold, Part::into_node)),
        els: Box::new(y.map_or(Node::Hold, Part::into_node)),
        parallel,
    })
}

/// Whether two states hold the very same segments for a variable, which
/// branches that leave it alone do.
fn shared(x: Option<&Vec<Seg>>, y: Option<&Vec<Seg>>) -> bool {
    match (x, y) {
        (Some(x), Some(y)) => {
            x.len() == y.len()
                && x.iter().zip(y).all(|(s, t)| {
                    s.lsb == t.lsb && s.width == t.width && Rc::ptr_eq(&s.node, &t.node)
                })
        }
        (None, None) => true,
        _ => false,
    }
}

/// Joins the states after the two branches of `cond`; bits a branch does
/// not assign keep the value from before the branch, or `Hold`.
fn merge(cond: &Node, pre: &State, mut a: State, mut b: State, parallel: bool) -> State {
    let mut out = pre.clone();
    let hole = Rc::new(Node::Hold);
    let mut keys: Vec<Key> = a.keys().chain(b.keys()).cloned().collect();
    keys.sort();
    keys.dedup();
    for key in keys {
        let pre_segs = pre.get(&key);
        let mut sa = a.remove(&key);
        let mut sb = b.remove(&key);
        if shared(sa.as_ref(), pre_segs) && shared(sb.as_ref(), pre_segs) {
            continue;
        }
        let mut bounds = Vec::new();
        for segs in [pre_segs, sa.as_ref(), sb.as_ref()] {
            for s in segs.into_iter().flatten() {
                bounds.push(s.lsb);
                bounds.push(s.lsb.saturating_add(s.width));
            }
        }
        bounds.sort_unstable();
        bounds.dedup();
        let mut segs = Vec::new();
        for w in bounds.windows(2) {
            let (lo, hi) = (w[0], w[1]);
            let na = sa
                .as_mut()
                .and_then(|s| take(s, lo, hi, &hole))
                .or_else(|| before(pre_segs, lo, hi));
            let nb = sb
                .as_mut()
                .and_then(|s| take(s, lo, hi, &hole))
                .or_else(|| before(pre_segs, lo, hi));
            let node = match (na, nb) {
                (None, None) => continue,
                (Some(x), Some(y)) if x.same(&y) => x.into_shared(),
                (x, y) => mux(cond, x, y, parallel),
            };
            segs.push(Seg {
                lsb: lo,
                width: hi - lo,
                node,
            });
        }
        out.insert(key, segs);
    }
    out
}

#[derive(Default)]
struct Exec {
    blk: State,
    nba: State,
    path: Vec<Node>,
    mem: Vec<MemWrite>,
    tasks: Vec<Node>,
    reads: BTreeSet<SignalId>,
}

impl Exec {
    fn eval(&mut self, e: &ir::Expr) -> Node {
        match &e.kind {
            ExprKind::Const(v) => Node::Const(v.clone()),
            ExprKind::Signal { sig, lsb } => {
                self.reads.insert(*sig);
                self.read(&Key::Sig(*sig), *lsb, e.width)
            }
            ExprKind::Dynamic { sig, index } => Node::Dynamic {
                sig: *sig,
                index: Box::new(self.eval(index)),
                width: e.width,
            },
            ExprKind::Local(n) => self.read(&Key::Local(n.clone()), 0, e.width),
            ExprKind::Unary(op, a) => fold(Node::Op {
                op: op.as_str().into(),
                args: vec![self.eval(a)],
            }),
            ExprKind::Binary(op, a, b) => fold(Node::Op {
                op: op.as_str().into(),
                args: vec![self.eval(a), self.eval(b)],
            }),
            ExprKind::Cond(c, a, b) => {
                let c = self.eval(c);
                match truth(&c) {
                    Some(true) => self.eval(a),
                    Some(false) => self.eval(b),
                    None => Node::Mux {
                        cond: Box::new(c),
                        then: Box::new(self.eval(a)),
                        els: Box::new(self.eval(b)),
                        parallel: false,
                    },
                }
            }
            ExprKind::Concat(v) => Node::Op {
                op: "{}".into(),
                args: v.iter().map(|x| self.eval(x)).collect(),
            },
            ExprKind::Replicate(n, x) => Node::Op {
                op: format!("replicate{n}"),
                args: vec![self.eval(x)],
            },
            ExprKind::Call(name, args) => Node::Op {
                op: name.clone(),
                args: args.iter().map(|x| self.eval(x)).collect(),
            },
            ExprKind::Opaque(v) => Node::Unknown(v.iter().map(|x| self.eval(x)).collect()),
        }
    }

    /// Bits of a variable as the process sees them now: blocking writes so
    /// far, the value at process start elsewhere.
    fn read(&self, key: &Key, lsb: u32, width: u32) -> Node {
        let orig = |lo: u32, w: u32| match key {
            Key::Sig(sig) => Node::Signal {
                sig: *sig,
                lsb: lo,
                width: w,
            },
            Key::Local(_) => Node::Unknown(Vec::new()),
        };
        let Some(segs) = self.blk.get(key) else {
            return orig(lsb, width);
        };
        let hi = lsb.saturating_add(width);
        let mut pieces = Vec::new();
        let mut pos = hi;
        for s in segs.iter().rev() {
            let s_hi = s.lsb.saturating_add(s.width);
            if s.lsb >= pos || s_hi <= lsb {
                continue;
            }
            let o_hi = s_hi.min(pos);
            let o_lo = s.lsb.max(lsb);
            if o_hi < pos {
                pieces.push(orig(o_hi, pos - o_hi));
            }
            pieces.push(slice(
                Node::clone(&s.node),
                o_lo - s.lsb,
                o_hi - o_lo,
                s.width,
            ));
            pos = o_lo;
        }
        if pos > lsb {
            pieces.push(orig(lsb, pos - lsb));
        }
        if pieces.len() == 1 {
            pieces.pop().unwrap_or(Node::Unknown(Vec::new()))
        } else {
            Node::Op {
                op: "{}".into(),
                args: pieces,
            }
        }
    }

    fn assign(&mut self, lhs: &[ir::Expr], rhs: &ir::Expr, blocking: bool) {
        let v = self.eval(rhs);
        let total: u32 = lhs.iter().map(|t| t.width).fold(0, u32::saturating_add);
        let mut top = total;
        for t in lhs {
            let w = t.width;
            let lo = top.saturating_sub(w);
            top = lo;
            let part = if lhs.len() == 1 {
                v.clone()
            } else {
                slice(v.clone(), lo, w, total)
            };
            let state = if blocking {
                &mut self.blk
            } else {
                &mut self.nba
            };
            match &t.kind {
                ExprKind::Signal { sig, lsb } => write(state, Key::Sig(*sig), *lsb, w, part),
                ExprKind::Local(n) => write(state, Key::Local(n.clone()), 0, w, part),
                ExprKind::Dynamic { sig, index } => {
                    let addr = self.eval(index);
                    self.mem.push(MemWrite {
                        sig: *sig,
                        addr,
                        data: part,
                        conds: self.path.clone(),
                    });
                }
                _ => {}
            }
        }
    }

    fn fork(
        &mut self,
        cond: Node,
        then: &dyn Fn(&mut Exec),
        els: &dyn Fn(&mut Exec),
        parallel: bool,
    ) {
        match truth(&cond) {
            Some(true) => return then(self),
            Some(false) => return els(self),
            None => {}
        }
        let pre_b = self.blk.clone();
        let pre_n = self.nba.clone();
        self.path.push(cond.clone());
        then(self);
        self.path.pop();
        let tb = std::mem::replace(&mut self.blk, pre_b.clone());
        let tn = std::mem::replace(&mut self.nba, pre_n.clone());
        self.path.push(not(cond.clone()));
        els(self);
        self.path.pop();
        let eb = std::mem::take(&mut self.blk);
        let en = std::mem::take(&mut self.nba);
        self.blk = merge(&cond, &pre_b, tb, eb, parallel);
        self.nba = merge(&cond, &pre_n, tn, en, parallel);
    }

    fn case_chain(
        &mut self,
        sel: &Node,
        items: &[CaseItem],
        default: Option<&Stmt>,
        eq: &str,
        parallel: bool,
        complete: bool,
    ) {
        let Some((first, rest)) = items.split_first() else {
            if let Some(d) = default {
                self.stmt(d);
            }
            return;
        };
        if rest.is_empty() && default.is_none() && complete {
            return self.stmt(&first.body);
        }
        let labels: Vec<Node> = first.labels.iter().map(|l| self.eval(l)).collect();
        let mut conds = labels.into_iter().map(|l| {
            fold(Node::Op {
                op: eq.into(),
                args: vec![sel.clone(), l],
            })
        });
        let Some(c0) = conds.next() else {
            self.case_chain(sel, rest, default, eq, parallel, complete);
            return;
        };
        let cond = fold(conds.fold(c0, |acc, c| Node::Op {
            op: "||".into(),
            args: vec![acc, c],
        }));
        let body = first.body.clone();
        self.fork(
            cond,
            &|ex: &mut Exec| ex.stmt(&body),
            &|ex: &mut Exec| ex.case_chain(sel, rest, default, eq, parallel, complete),
            parallel,
        );
    }

    fn stmt(&mut self, s: &Stmt) {
        match s {
            Stmt::Assign {
                lhs, rhs, blocking, ..
            } => self.assign(lhs, rhs, *blocking),
            Stmt::If {
                cond,
                then,
                els,
                qualifier,
            } => {
                let c = self.eval(cond);
                let parallel = matches!(qualifier, Qualifier::Unique | Qualifier::Unique0);
                self.fork(
                    c,
                    &|ex: &mut Exec| ex.stmt(then),
                    &|ex: &mut Exec| {
                        if let Some(e) = els {
                            ex.stmt(e);
                        }
                    },
                    parallel,
                );
            }
            Stmt::Case {
                sel,
                items,
                default,
                kind,
                qualifier,
                full,
            } => {
                let s = self.eval(sel);
                let labels: Vec<&ir::Expr> = items.iter().flat_map(|i| &i.labels).collect();
                let complete = *full || (*kind == CaseKind::Case && covers_all(&labels, sel.width));
                let eq = match kind {
                    CaseKind::Case => "==",
                    CaseKind::Casez | CaseKind::Casex | CaseKind::Inside => "==?",
                };
                let parallel = matches!(qualifier, Qualifier::Unique | Qualifier::Unique0);
                self.case_chain(&s, items, default.as_deref(), eq, parallel, complete);
            }
            Stmt::Block(v) => {
                for x in v {
                    self.stmt(x);
                }
            }
            Stmt::Loop(b) => self.stmt(b),
            Stmt::Call(_, args) => {
                let vals: Vec<Node> = args.iter().map(|a| self.eval(a)).collect();
                self.tasks.extend(vals);
            }
            Stmt::Null => {}
        }
    }
}
