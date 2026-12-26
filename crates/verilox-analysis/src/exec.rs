// SPDX-License-Identifier: Apache-2.0
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use verilox_const::{Bit, LogicVec};
use verilox_elab::internal::Range;
use verilox_elab::ir::{self, CaseItem, CaseKind, Edge, ExprKind, Qualifier, Stmt};
use verilox_elab::{Design, InstanceId, SignalId};
use verilox_span::Span;

use crate::node::{is_operator, Node};

/// A variable whose value a process tracks.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Key {
    Sig(SignalId),
    Local(String),
}

/// A value while a process runs: a `Node` whose operands are shared with
/// the other values that use them.
#[derive(Debug)]
struct Val {
    kind: Kind,
    /// Nodes in the `Node` tree it stands for, saturating.
    size: usize,
    /// Whether a part of it became `Unknown` because of its size.
    cut: bool,
    /// What it reads, kept once a cap has needed it.
    leaves: OnceCell<Rc<Leaves>>,
}

type V = Rc<Val>;

#[derive(Debug, PartialEq)]
enum Kind {
    Const(LogicVec),
    Signal {
        sig: SignalId,
        lsb: u32,
        width: u32,
    },
    Dynamic {
        sig: SignalId,
        index: V,
        width: u32,
        stride: i64,
        bias: i64,
    },
    Select {
        base: V,
        index: V,
        width: u32,
        stride: i64,
        bias: i64,
    },
    Op {
        op: String,
        args: Vec<V>,
        width: u32,
        signed: bool,
    },
    Slice {
        base: V,
        lsb: u32,
        width: u32,
    },
    Mux {
        cond: V,
        then: V,
        els: V,
        parallel: bool,
    },
    Hold,
    Unknown(Vec<V>),
}

impl PartialEq for Val {
    fn eq(&self, other: &Val) -> bool {
        std::ptr::eq(self, other) || (self.size == other.size && self.kind == other.kind)
    }
}

fn val(kind: Kind) -> V {
    let (mut size, mut cut) = (1usize, false);
    let mut add = |v: &V| {
        size = size.saturating_add(v.size);
        cut |= v.cut;
    };
    match &kind {
        Kind::Const(_) | Kind::Signal { .. } | Kind::Hold => {}
        Kind::Dynamic { index: v, .. } | Kind::Slice { base: v, .. } => add(v),
        Kind::Op { args, .. } | Kind::Unknown(args) => args.iter().for_each(add),
        Kind::Select { base, index, .. } => {
            add(base);
            add(index);
        }
        Kind::Mux {
            cond, then, els, ..
        } => {
            add(cond);
            add(then);
            add(els);
        }
    }
    Rc::new(Val {
        kind,
        size,
        cut,
        leaves: OnceCell::new(),
    })
}

fn to_node(v: &V) -> Node {
    match &v.kind {
        Kind::Const(c) => Node::Const(c.clone()),
        Kind::Signal { sig, lsb, width } => Node::Signal {
            signal: *sig,
            lsb: *lsb,
            width: *width,
        },
        Kind::Dynamic {
            sig,
            index,
            width,
            stride,
            bias,
        } => Node::Dynamic {
            signal: *sig,
            index: Box::new(to_node(index)),
            width: *width,
            stride: *stride,
            bias: *bias,
        },
        Kind::Select {
            base,
            index,
            width,
            stride,
            bias,
        } => Node::Select {
            base: Box::new(to_node(base)),
            index: Box::new(to_node(index)),
            width: *width,
            stride: *stride,
            bias: *bias,
        },
        Kind::Op {
            op,
            args,
            width,
            signed,
        } => Node::Op {
            op: op.clone(),
            args: args.iter().map(to_node).collect(),
            width: *width,
            signed: *signed,
        },
        Kind::Slice { base, lsb, width } => Node::Slice {
            base: Box::new(to_node(base)),
            lsb: *lsb,
            width: *width,
        },
        Kind::Mux {
            cond,
            then,
            els,
            parallel,
        } => Node::Mux {
            cond: Box::new(to_node(cond)),
            then_value: Box::new(to_node(then)),
            else_value: Box::new(to_node(els)),
            parallel: *parallel,
        },
        Kind::Hold => Node::Hold,
        Kind::Unknown(args) => Node::Unknown(args.iter().map(to_node).collect()),
    }
}

/// Bits `lsb..lsb + width` of a variable and their value.
#[derive(Clone, Debug)]
struct Piece {
    lsb: u32,
    width: u32,
    val: V,
    /// Width of `val`, wider than `width` when an assignment truncated it.
    src: u32,
}

type State = BTreeMap<Key, Vec<Piece>>;

/// Bits `lsb..lsb + width` of a signal and the value a process gives them.
pub(crate) struct Seg {
    pub lsb: u32,
    pub width: u32,
    pub node: Node,
}

/// A write through a run-time index, such as `mem[addr] <= data`, to bits
/// `lsb..lsb + width` of the word.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MemWrite {
    pub sig: SignalId,
    pub addr: Node,
    pub lsb: u32,
    pub width: u32,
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
    /// Loops whose iterations are not known.
    pub loops: Vec<Span>,
    /// What the analysis leaves out, and where.
    pub unfollowed: Vec<(Span, String)>,
}

pub(crate) fn slice(mut node: Node, off: u32, width: u32, total: u32) -> Node {
    if off == 0 && width >= total {
        return node;
    }
    match &mut node {
        Node::Slice { lsb, width: w, .. } => {
            (*lsb, *w) = (lsb.saturating_add(off), width);
            node
        }
        Node::Const(v) => Node::Const(v.part_select(Some(i64::from(off)), width)),
        _ => Node::Slice {
            base: Box::new(node),
            lsb: off,
            width,
        },
    }
}

/// A condition: an operator with a one-bit result.
fn logic(op: &str, args: Vec<V>) -> V {
    val(Kind::Op {
        op: op.into(),
        args,
        width: 1,
        signed: false,
    })
}

fn concat(args: Vec<V>, width: u32) -> V {
    val(Kind::Op {
        op: "{}".into(),
        args,
        width,
        signed: false,
    })
}

/// Bits of a value, when it has a width of its own.
fn own_width(v: &V) -> Option<u32> {
    match &v.kind {
        Kind::Const(c) => Some(c.width()),
        Kind::Signal { width, .. }
        | Kind::Dynamic { width, .. }
        | Kind::Select { width, .. }
        | Kind::Slice { width, .. }
        | Kind::Op { width, .. } => Some(*width),
        Kind::Mux { then, els, .. } => Some(own_width(then)?.max(own_width(els)?)),
        Kind::Hold | Kind::Unknown(_) => None,
    }
}

/// `v` with the zeros above it written out, for where the number of its
/// bits matters.
fn exact(v: V, width: u32) -> V {
    let pad = own_width(&v).map_or(0, |w| width.saturating_sub(w));
    if pad == 0 {
        return v;
    }
    match &v.kind {
        Kind::Const(c) => val(Kind::Const(c.clone().with_signed(false).resize(width))),
        _ => concat(vec![val(Kind::Const(LogicVec::zeros(pad))), v], width),
    }
}

/// `v`, of `width` bits, with its sign extended to `to` bits when `signed`
/// (LRM 11.8.2).
fn extend(v: V, width: u32, to: u32, signed: bool) -> V {
    let pad = to.saturating_sub(width);
    let Some(top) = width.checked_sub(1).filter(|_| pad > 0 && signed) else {
        return v;
    };
    let v = match &v.kind {
        Kind::Const(c) => return val(Kind::Const(c.clone().with_signed(true).resize(to))),
        Kind::Op { op, args, .. } if op == "$signed" => match args.as_slice() {
            [a] if own_width(a) == Some(width) => Rc::clone(a),
            _ => v,
        },
        _ => v,
    };
    let sign = val(Kind::Op {
        op: format!("{{{pad}{{}}}}"),
        args: vec![cut(Rc::clone(&v), top, 1, width)],
        width: pad,
        signed: false,
    });
    concat(vec![sign, v], to)
}

/// `v`, the value of `e` in a context of `width` bits, extended to them
/// where the operators in it do not say how.
fn extend_leaf(v: V, e: &ir::Expr, width: u32, signed: bool) -> V {
    match &v.kind {
        Kind::Op { width: w, .. } if *w >= width => v,
        Kind::Mux { .. } if matches!(e.kind, ExprKind::Cond(..)) => v,
        _ => extend(v, e.width, width, signed),
    }
}

/// `slice` for a running value; bits above the value are 0.
fn cut(v: V, off: u32, width: u32, total: u32) -> V {
    if off == 0 && width >= total {
        return v;
    }
    let inside = own_width(&v).map_or(width, |w| w.saturating_sub(off).min(width));
    if inside == 0 {
        return val(Kind::Const(LogicVec::zeros(width)));
    }
    if off == 0 && own_width(&v) == Some(inside) {
        return v;
    }
    let width = inside;
    let kind = match &v.kind {
        Kind::Signal { sig, lsb, .. } => Kind::Signal {
            sig: *sig,
            lsb: lsb.saturating_add(off),
            width,
        },
        Kind::Slice { base, lsb, .. } => Kind::Slice {
            base: Rc::clone(base),
            lsb: lsb.saturating_add(off),
            width,
        },
        Kind::Const(c) => Kind::Const(c.part_select(Some(i64::from(off)), width)),
        _ => Kind::Slice {
            base: Rc::clone(&v),
            lsb: off,
            width,
        },
    };
    val(kind)
}

/// Bits `at..at + width` of a value of `total` bits, x for those it does not
/// have and where the position is not known.
fn part_of(v: V, at: Option<i64>, width: u32, total: u32) -> V {
    let xs = |n: i64| {
        let n = u32::try_from(n).ok().filter(|&n| n > 0)?;
        Some(val(Kind::Const(LogicVec::xs(n))))
    };
    let Some(at) = at else {
        return val(Kind::Const(LogicVec::xs(width)));
    };
    let end = at.saturating_add(i64::from(width));
    let (start, stop) = (at.max(0), end.min(i64::from(total)));
    let inside = u32::try_from(start).ok().zip(
        u32::try_from(stop.saturating_sub(start))
            .ok()
            .filter(|&n| n > 0),
    );
    let Some((start, n)) = inside else {
        return val(Kind::Const(LogicVec::xs(width)));
    };
    let found = cut(v, start, n, total);
    if n == width {
        return found;
    }
    let above = xs(end - stop);
    let below = xs(i64::from(start) - at);
    let parts = above.into_iter().chain([found]).chain(below);
    concat(parts.collect(), width)
}

fn not(c: V) -> V {
    fold(logic("!", vec![c]))
}

fn truth(v: &V) -> Option<bool> {
    match &v.kind {
        Kind::Const(c) => c.to_bool(),
        _ => None,
    }
}

fn bit(b: bool) -> V {
    val(Kind::Const(LogicVec::from_u64(1, u64::from(b), false)))
}

/// Simplifies conditions on constants, such as those parameters produce.
fn fold(v: V) -> V {
    let folded = match &v.kind {
        Kind::Mux {
            cond, then, els, ..
        } => match truth(cond) {
            Some(true) => Some(Rc::clone(then)),
            Some(false) => Some(Rc::clone(els)),
            None => None,
        },
        Kind::Op { op, args, .. } => fold_op(op, args),
        _ => None,
    };
    folded.unwrap_or(v)
}

fn fold_op(op: &str, args: &[V]) -> Option<V> {
    let truths: Vec<Option<bool>> = args.iter().map(truth).collect();
    match op {
        "!" if truths.len() == 1 => truths[0].map(|b| bit(!b)),
        "&&" | "||" if args.len() == 2 && truths.contains(&Some(op == "&&")) => {
            let other = usize::from(truths[0] == Some(op == "&&"));
            let other = &args[other];
            (is_bool(other) || truth(other).is_some()).then(|| match truth(other) {
                Some(t) => bit(t),
                None => Rc::clone(other),
            })
        }
        "&&" if truths.contains(&Some(false)) => Some(bit(false)),
        "||" if truths.contains(&Some(true)) => Some(bit(true)),
        _ if args.len() == 2 => match (&args[0].kind, &args[1].kind) {
            (Kind::Const(a), Kind::Const(b)) => {
                let v = match op {
                    "==" => a.logic_eq(b),
                    "!=" => a.logic_ne(b),
                    "===" => a.case_eq(b),
                    "!==" => a.case_ne(b),
                    "==?" => a.wildcard_eq(b),
                    "!=?" => a.wildcard_ne(b),
                    "<" => a.lt(b),
                    "<=" => a.le(b),
                    ">" => a.gt(b),
                    ">=" => a.ge(b),
                    "&&" => a.logical_and(b),
                    "||" => a.logical_or(b),
                    _ => return None,
                };
                Some(val(Kind::Const(v)))
            }
            _ => None,
        },
        "&&" | "||" if truths.iter().all(|t| t.is_some()) => {
            Some(bit(truths.iter().flatten().fold(op == "&&", |acc, &t| {
                if op == "&&" {
                    acc && t
                } else {
                    acc || t
                }
            })))
        }
        _ => None,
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

/// Value of an expression read outside any process and design.
pub(crate) fn pure(e: &ir::Expr) -> Node {
    to_node(&Exec::default().eval(e))
}

/// Value of an expression of `instance` read outside any process.
pub(crate) fn value(design: &Design, instance: InstanceId, e: &ir::Expr) -> Node {
    let mut ex = Exec {
        design: Some((design, instance)),
        ..Exec::default()
    };
    to_node(&ex.eval(e))
}

/// Value that an input port of `width` bits gets from an expression of
/// `parent`, as if assigned (LRM 23.3.3).
pub(crate) fn port_value(
    design: &Design,
    parent: Option<InstanceId>,
    e: &ir::Expr,
    width: u32,
) -> Node {
    let mut ex = Exec {
        design: parent.map(|p| (design, p)),
        ..Exec::default()
    };
    to_node(&ex.assigned(e, width))
}

/// A signal of `width` bits assigned to `to` bits.
pub(crate) fn signal_value(sig: SignalId, width: u32, to: u32, signed: bool) -> Node {
    let v = val(Kind::Signal { sig, lsb: 0, width });
    to_node(&extend(v, width, to, signed))
}

/// Calls `f` on every expression in `s`.
fn exprs(s: &Stmt, f: &mut impl FnMut(&ir::Expr)) {
    match s {
        Stmt::Assign { lhs, rhs, .. } => {
            lhs.iter().for_each(|e| e.visit(f));
            rhs.visit(f);
        }
        Stmt::If {
            cond,
            then_branch,
            else_branch,
            ..
        } => {
            cond.visit(f);
            exprs(then_branch, f);
            if let Some(s) = else_branch {
                exprs(s, f);
            }
        }
        Stmt::Case {
            selector,
            items,
            default,
            ..
        } => {
            selector.visit(f);
            for i in items {
                i.labels.iter().for_each(|e| e.visit(f));
                exprs(&i.body, f);
            }
            if let Some(s) = default {
                exprs(s, f);
            }
        }
        Stmt::Block(v) => v.iter().for_each(|s| exprs(s, f)),
        Stmt::Loop { body, .. } => exprs(body, f),
        Stmt::Call(_, args) => args.iter().for_each(|e| e.visit(f)),
        Stmt::Return(Some(e)) => e.visit(f),
        _ => {}
    }
}

/// Runs a process symbolically.
pub(crate) fn run(design: &Design, instance: InstanceId, p: &ir::Process) -> Outcome {
    let mut ex = Exec {
        design: Some((design, instance)),
        span: Some(p.span),
        clocked: p.events.iter().any(|e| e.edge != Edge::Any),
        ..Exec::default()
    };
    ex.stmt(&p.body);
    let mut keys: Vec<Key> = ex.blk.keys().chain(ex.nba.keys()).cloned().collect();
    keys.sort();
    keys.dedup();
    let mut values = Vec::new();
    for key in keys {
        let Key::Sig(sig) = key else { continue };
        let mut state = State::new();
        for s in ex.blk.get(&key).into_iter().flatten() {
            write_src(
                &mut state,
                key.clone(),
                s.lsb,
                s.width,
                Rc::clone(&s.val),
                s.src,
            );
        }
        for s in ex.nba.get(&key).into_iter().flatten() {
            write_src(
                &mut state,
                key.clone(),
                s.lsb,
                s.width,
                Rc::clone(&s.val),
                s.src,
            );
        }
        for s in state.remove(&key).unwrap_or_default() {
            let v = match ex.clocked {
                true => s.val,
                false => {
                    let mut paths = Paths {
                        all: ex.guarded,
                        ..Paths::default()
                    };
                    paths.prune(&s.val)
                }
            };
            if v.cut {
                let signal = design[sig.instance()].signals.get(sig.index());
                ex.unfollowed.extend(ex.span.zip(signal).map(|(at, s)| {
                    let name = &s.name;
                    let what = format!(
                        "value of '{name}' has over {MAX_NODES} terms, part of it is unknown"
                    );
                    (at, what)
                }));
            }
            values.push((
                sig,
                Seg {
                    lsb: s.lsb,
                    width: s.width,
                    node: to_node(&v),
                },
            ));
        }
    }
    Outcome {
        values,
        mem_writes: ex.mem,
        task_args: ex.tasks,
        reads: ex.reads,
        loops: ex.loops,
        unfollowed: ex.unfollowed,
    }
}

/// Most nodes a stored value keeps. A value that reads a variable twice per
/// step grows exponentially (a CRC loop doubles it every iteration); past
/// this it becomes `Unknown` over the bit ranges it reads, which keeps its
/// dependencies, and over `hold` or a `z` constant when it has them.
const MAX_NODES: usize = 1 << 16;

/// Most positions a write through a run-time index is split into; past this
/// the variable becomes `Unknown` over its old value, the index and the data.
const MAX_POSITIONS: usize = 64;

/// Bits of a signal: the lowest one and how many.
type Bits = (SignalId, u32, u32);

/// What a value reads, in the order a walk of its tree meets it: bit ranges
/// without repeats, whether some path holds, and the first `z` constant.
#[derive(Debug, Default)]
struct Leaves {
    ranges: Vec<Bits>,
    hold: bool,
    z: Option<LogicVec>,
}

#[derive(Default)]
struct Gather {
    out: Leaves,
    seen: BTreeSet<Bits>,
    visited: HashSet<*const Val>,
}

impl Gather {
    fn range(&mut self, r: Bits) {
        if self.seen.insert(r) {
            self.out.ranges.push(r);
        }
    }

    fn absorb(&mut self, l: &Leaves) {
        for &r in &l.ranges {
            self.range(r);
        }
        self.out.hold |= l.hold;
        if self.out.z.is_none() {
            self.out.z.clone_from(&l.z);
        }
    }

    /// Walks `v` once per shared value: a value met again adds nothing new.
    fn walk(&mut self, v: &V) {
        if !self.visited.insert(Rc::as_ptr(v)) {
            return;
        }
        if let Some(l) = v.leaves.get() {
            let l = Rc::clone(l);
            self.absorb(&l);
            return;
        }
        match &v.kind {
            Kind::Signal { sig, lsb, width } => self.range((*sig, *lsb, *width)),
            Kind::Dynamic { sig, index, .. } => {
                self.range((*sig, 0, u32::MAX));
                self.walk(index);
            }
            Kind::Hold => self.out.hold = true,
            Kind::Const(c) => {
                if self.out.z.is_none() && (0..c.width()).any(|i| c.get(i) == Bit::Z) {
                    self.out.z = Some(c.clone());
                }
            }
            Kind::Op { args, .. } | Kind::Unknown(args) => {
                for a in args {
                    self.walk(a);
                }
            }
            Kind::Slice { base, .. } => self.walk(base),
            Kind::Select { base, index, .. } => {
                self.walk(base);
                self.walk(index);
            }
            Kind::Mux {
                cond, then, els, ..
            } => {
                self.walk(cond);
                self.walk(then);
                self.walk(els);
            }
        }
    }
}

fn leaves(v: &V) -> Rc<Leaves> {
    Rc::clone(v.leaves.get_or_init(|| {
        let mut g = Gather::default();
        g.walk(v);
        Rc::new(g.out)
    }))
}

fn cap(v: V) -> V {
    if v.size <= MAX_NODES {
        return v;
    }
    too_large(&[&v])
}

fn too_large(vals: &[&V]) -> V {
    let mut v = unknown_over(vals);
    if let Some(v) = Rc::get_mut(&mut v) {
        v.cut = true;
    }
    v
}

/// `Unknown` over the bit ranges `vals` read, in order, then `hold` and
/// the first `z` constant when they have them.
fn unknown_over(vals: &[&V]) -> V {
    let mut g = Gather::default();
    for v in vals {
        g.absorb(&leaves(v));
    }
    let mut args: Vec<V> = g
        .out
        .ranges
        .iter()
        .map(|&(sig, lsb, width)| val(Kind::Signal { sig, lsb, width }))
        .collect();
    if g.out.hold {
        args.push(val(Kind::Hold));
    }
    if let Some(z) = g.out.z {
        args.push(val(Kind::Const(z)));
    }
    val(Kind::Unknown(args))
}

fn write(state: &mut State, key: Key, lsb: u32, width: u32, v: V) {
    write_src(state, key, lsb, width, v, width);
}

/// `write` of a value of `src` bits, which reads of the bits truncate.
fn write_src(state: &mut State, key: Key, lsb: u32, width: u32, v: V, src: u32) {
    let v = cap(v);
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
            out.push(Piece {
                lsb: s.lsb,
                width: lsb - s.lsb,
                val: cut(Rc::clone(&s.val), 0, lsb - s.lsb, s.src),
                src: lsb - s.lsb,
            });
        }
        if s_hi > hi {
            out.push(Piece {
                lsb: hi,
                width: s_hi - hi,
                val: cut(s.val, hi - s.lsb, s_hi - hi, s.src),
                src: s_hi - hi,
            });
        }
    }
    out.push(Piece {
        lsb,
        width,
        val: v,
        src: src.max(width),
    });
    out.sort_by_key(|s| s.lsb);
    *segs = out;
}

/// The segment holding bits `lo..hi`, if any, and whether it is exactly
/// those bits.
fn covering(segs: &[Piece], lo: u32, hi: u32) -> Option<(usize, bool)> {
    let i = segs
        .iter()
        .position(|s| s.lsb <= lo && s.lsb.saturating_add(s.width) >= hi)?;
    Some((i, lo == segs[i].lsb && hi - lo >= segs[i].width))
}

/// Bits `lo..hi` and the width of their value: an untruncated value for a
/// whole segment.
fn bits(segs: &[Piece], lo: u32, hi: u32) -> Option<(V, u32)> {
    let (i, whole) = covering(segs, lo, hi)?;
    let s = &segs[i];
    Some(match whole {
        true => (Rc::clone(&s.val), s.src),
        false => (cut(Rc::clone(&s.val), lo - s.lsb, hi - lo, s.src), hi - lo),
    })
}

/// Bits `lsb..lsb + width` from segments, and from `missing` where there is
/// none.
fn pieces(segs: Option<&Vec<Piece>>, lsb: u32, width: u32, missing: &dyn Fn(u32, u32) -> V) -> V {
    let hi = lsb.saturating_add(width);
    let mut out = Vec::new();
    let mut pos = hi;
    for s in segs.into_iter().flatten().rev() {
        let s_hi = s.lsb.saturating_add(s.width);
        if s.lsb >= pos || s_hi <= lsb {
            continue;
        }
        let o_hi = s_hi.min(pos);
        let o_lo = s.lsb.max(lsb);
        if o_hi < pos {
            out.push(missing(o_hi, pos - o_hi));
        }
        let part = cut(Rc::clone(&s.val), o_lo - s.lsb, o_hi - o_lo, s.src);
        out.push(exact(part, o_hi - o_lo));
        pos = o_lo;
    }
    if pos > lsb {
        out.push(missing(lsb, pos - lsb));
    }
    match <[V; 1]>::try_from(out) {
        Ok([one]) => one,
        Err(args) => concat(args, width),
    }
}

/// `cond ? x : y`, `Hold` for a missing side, capped like a written value.
fn mux(cond: &V, x: Option<V>, y: Option<V>, parallel: bool) -> V {
    let x = x.unwrap_or_else(|| val(Kind::Hold));
    let y = y.unwrap_or_else(|| val(Kind::Hold));
    let size = 1usize
        .saturating_add(cond.size)
        .saturating_add(x.size)
        .saturating_add(y.size);
    if size > MAX_NODES {
        return too_large(&[cond, &x, &y]);
    }
    val(Kind::Mux {
        cond: Rc::clone(cond),
        then: x,
        els: y,
        parallel,
    })
}

/// Most values `Paths` looks at.
const MAX_STEPS: usize = 1 << 14;

/// The conditions on the way to a value, which rule out some paths further
/// on: after `if (a) begin ...; disable b; end`, what follows runs under `!a`.
#[derive(Default)]
struct Paths {
    known: Vec<(V, bool)>,
    steps: usize,
    /// Drop every branch that cannot be reached, not only those that hold.
    all: bool,
}

impl Paths {
    fn truth(&mut self, v: &V) -> Option<bool> {
        self.steps += 1 + self.known.len();
        if let Some(b) = truth(v) {
            return Some(b);
        }
        if let Some((_, b)) = self.known.iter().find(|(k, _)| k == v) {
            return Some(*b);
        }
        let Kind::Op { op, args, .. } = &v.kind else {
            return None;
        };
        match (op.as_str(), args.as_slice()) {
            ("!", [a]) => self.truth(a).map(|b| !b),
            ("&&" | "||", [a, b]) => {
                let decides = op == "||";
                match (self.truth(a), self.truth(b)) {
                    (Some(x), _) | (_, Some(x)) if x == decides => Some(x),
                    (Some(_), Some(_)) => Some(!decides),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn learn(&mut self, v: &V, value: bool) {
        self.known.push((Rc::clone(v), value));
        let Kind::Op { op, args, .. } = &v.kind else {
            return;
        };
        match (op.as_str(), args.as_slice()) {
            ("!", [a]) => self.learn(a, !value),
            ("&&" | "||", [a, b]) if (op == "&&") == value => {
                self.learn(a, value);
                self.learn(b, value);
            }
            _ => {}
        }
    }

    /// Adds what follows from an `a || b` that is true or an `a && b` that is
    /// false once one side is known.
    fn conclude(&mut self) {
        let mut at = 0;
        while at < self.known.len() && self.steps < MAX_STEPS {
            let (v, value) = self.known[at].clone();
            at += 1;
            let Kind::Op { op, args, .. } = &v.kind else {
                continue;
            };
            let [a, b] = args.as_slice() else { continue };
            if !matches!(op.as_str(), "&&" | "||") || (op == "||") != value {
                continue;
            }
            let rest = match (self.truth(a), self.truth(b)) {
                (Some(x), None) if x != value => b,
                (None, Some(x)) if x != value => a,
                _ => continue,
            };
            self.learn(rest, value);
            at = 0;
        }
    }

    /// `v` without the branches that cannot be reached.
    fn prune(&mut self, v: &V) -> V {
        self.steps += 1;
        if self.steps >= MAX_STEPS || !(self.all || leaves(v).hold) {
            return Rc::clone(v);
        }
        let kind = match &v.kind {
            Kind::Mux {
                cond,
                then,
                els,
                parallel,
            } => {
                match self.truth(cond) {
                    Some(true) => return self.prune(then),
                    Some(false) => return self.prune(els),
                    None => {}
                }
                let mut under = |value: bool, branch: &V| {
                    let before = self.known.len();
                    self.learn(cond, value);
                    self.conclude();
                    let v = self.prune(branch);
                    self.known.truncate(before);
                    v
                };
                Kind::Mux {
                    cond: Rc::clone(cond),
                    then: under(true, then),
                    els: under(false, els),
                    parallel: *parallel,
                }
            }
            Kind::Op {
                op,
                args,
                width,
                signed,
            } => Kind::Op {
                op: op.clone(),
                args: args.iter().map(|a| self.prune(a)).collect(),
                width: *width,
                signed: *signed,
            },
            Kind::Slice { base, lsb, width } => Kind::Slice {
                base: self.prune(base),
                lsb: *lsb,
                width: *width,
            },
            _ => return Rc::clone(v),
        };
        val(kind)
    }
}

/// Whether a condition only asks if a `break`, `continue`, `return` or
/// `disable` skips the statement.
fn is_guard(cond: &ir::Expr) -> bool {
    match &cond.kind {
        ExprKind::Unary(_, a) => is_guard(a),
        ExprKind::Binary(_, a, b) => is_guard(a) && is_guard(b),
        ExprKind::Local(name) => name.starts_with('$'),
        _ => false,
    }
}

/// Simplifies what `state` has and `before` has not for paths on which
/// `cond` holds. Without this a value that each iteration of a loop may set
/// before it ends the loop doubles every time.
fn assume(state: &mut State, before: &State, cond: &V) {
    let mut paths = Paths {
        all: true,
        ..Paths::default()
    };
    paths.learn(cond, true);
    paths.conclude();
    for (key, segs) in state {
        let old = before.get(key);
        for s in segs {
            let same = |o: &Piece| Rc::ptr_eq(&o.val, &s.val);
            if !old.into_iter().flatten().any(same) {
                paths.steps = 0;
                s.val = paths.prune(&s.val);
            }
        }
    }
}

/// Whether a value is 0 or 1.
fn is_bool(v: &V) -> bool {
    match &v.kind {
        Kind::Const(c) => c.width() == 1,
        Kind::Signal { width, .. } | Kind::Slice { width, .. } => *width == 1,
        Kind::Dynamic { width, .. } | Kind::Select { width, .. } => *width == 1,
        Kind::Op { op, width, .. } => *width == 1 && is_operator(op),
        _ => false,
    }
}

/// The operands of a chain of `||`.
fn alternatives(v: &V, out: &mut Vec<V>) {
    match &v.kind {
        Kind::Op { op, args, .. } if op == "||" => args.iter().for_each(|a| alternatives(a, out)),
        _ if truth(v) == Some(false) || out.contains(v) => {}
        _ => out.push(Rc::clone(v)),
    }
}

fn any_of(parts: Vec<V>) -> V {
    if parts.iter().any(|p| truth(p) == Some(true)) {
        return bit(true);
    }
    let join = |a, b| logic("||", vec![a, b]);
    parts.into_iter().reduce(join).unwrap_or_else(|| bit(false))
}

/// `cond ? x : y` for a flag of a `break`, `continue` or `disable`. A flag
/// only ever gets set, so `x` is `y` with more ways to be set.
fn flag_mux(cond: &V, x: Option<V>, y: Option<V>) -> V {
    let y = y.unwrap_or_else(|| bit(false));
    let x = x.unwrap_or_else(|| Rc::clone(&y));
    let parts = |v: &V| {
        let mut out = Vec::new();
        alternatives(v, &mut out);
        out
    };
    let (before, after) = (parts(&y), parts(&x));
    let raised = truth(&x) == Some(true);
    if !is_bool(cond) || !(raised || before.iter().all(|p| after.contains(p))) {
        return mux(cond, Some(x), Some(y), false);
    }
    if let Kind::Op { op, args, .. } = &cond.kind {
        let skipped = op == "!"
            && args
                .iter()
                .all(|a| parts(a).iter().all(|p| before.contains(p)));
        if skipped {
            return x;
        }
    }
    let mut all = before;
    let more: Vec<V> = after.into_iter().filter(|p| !all.contains(p)).collect();
    if !more.is_empty() {
        let new = any_of(more);
        all.push(match truth(&new) {
            Some(true) => Rc::clone(cond),
            _ => logic("&&", vec![Rc::clone(cond), new]),
        });
    }
    any_of(all)
}

/// Whether two states hold the very same segments for a variable, which
/// branches that leave it alone do.
fn shared(x: Option<&Vec<Piece>>, y: Option<&Vec<Piece>>) -> bool {
    match (x, y) {
        (Some(x), Some(y)) => {
            x.len() == y.len()
                && x.iter().zip(y).all(|(s, t)| {
                    s.lsb == t.lsb && s.width == t.width && Rc::ptr_eq(&s.val, &t.val)
                })
        }
        (None, None) => true,
        _ => false,
    }
}

/// Joins the states after the two branches of `cond`; bits a branch does
/// not assign keep the value from before the branch, or `Hold`.
fn merge(cond: &V, pre: &State, mut a: State, mut b: State, parallel: bool) -> State {
    let mut out = pre.clone();
    let mut keys: Vec<Key> = a.keys().chain(b.keys()).cloned().collect();
    keys.sort();
    keys.dedup();
    for key in keys {
        let pre_segs = pre.get(&key);
        let sa = a.remove(&key);
        let sb = b.remove(&key);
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
        let before = |lo: u32, hi: u32| pre_segs.and_then(|s| bits(s, lo, hi));
        let mut segs = Vec::new();
        for w in bounds.windows(2) {
            let (lo, hi) = (w[0], w[1]);
            let na = sa
                .as_deref()
                .and_then(|s| bits(s, lo, hi))
                .or_else(|| before(lo, hi));
            let nb = sb
                .as_deref()
                .and_then(|s| bits(s, lo, hi))
                .or_else(|| before(lo, hi));
            let src = [&na, &nb]
                .into_iter()
                .flatten()
                .fold(hi - lo, |w, (_, n)| w.max(*n));
            let (na, nb) = (na.map(|(v, _)| v), nb.map(|(v, _)| v));
            let v = match (na, nb) {
                (None, None) => continue,
                (Some(x), Some(y)) if x == y => x,
                (x, y) if matches!(&key, Key::Local(n) if n.starts_with('$')) => {
                    flag_mux(cond, x, y)
                }
                (x, y) => mux(cond, x, y, parallel),
            };
            segs.push(Piece {
                lsb: lo,
                width: hi - lo,
                val: v,
                src,
            });
        }
        out.insert(key, segs);
    }
    out
}

/// The targets of the blocking assignments in `s`.
fn assigned<'s>(s: &'s Stmt, out: &mut Vec<&'s ir::Expr>) {
    match s {
        Stmt::Assign { lhs, blocking, .. } => {
            if *blocking {
                out.extend(lhs);
            }
        }
        Stmt::If {
            then_branch,
            else_branch,
            ..
        } => {
            assigned(then_branch, out);
            if let Some(s) = else_branch {
                assigned(s, out);
            }
        }
        Stmt::Case { items, default, .. } => {
            for i in items {
                assigned(&i.body, out);
            }
            if let Some(s) = default {
                assigned(s, out);
            }
        }
        Stmt::Block(v) => v.iter().for_each(|s| assigned(s, out)),
        Stmt::Loop { body, .. } => assigned(body, out),
        _ => {}
    }
}

/// The pieces of `after` that are not in `before`.
fn fresh(before: &State, after: &State) -> Vec<(Key, Piece)> {
    let mut out = Vec::new();
    for (key, segs) in after {
        let old = before.get(key);
        for s in segs {
            let same =
                |o: &Piece| o.lsb == s.lsb && o.width == s.width && Rc::ptr_eq(&o.val, &s.val);
            if !old.into_iter().flatten().any(same) {
                out.push((key.clone(), s.clone()));
            }
        }
    }
    out
}

/// A target or operand behind run-time indexes: `width` bits from
/// `bias` plus `stride * index` for every index.
struct Place {
    key: Key,
    /// Width of the variable.
    total: u32,
    bias: i64,
    runs: Vec<Run>,
    /// Lowest bit selected within what the indexes select.
    inner: u32,
    /// Width of what the first index selects.
    word: u32,
    /// The bits the target can reach: those of the value the first index
    /// selects from (LRM 11.5.1).
    bounds: (i64, i64),
}

impl Place {
    /// Narrows the bounds to the `width` bits selected so far, whose position
    /// is known.
    fn narrow(&mut self, width: u32) {
        let (lo, hi) = self.bounds;
        let end = self.bias.saturating_add(i64::from(width));
        self.bounds = (lo.max(self.bias), hi.min(end));
    }

    /// The part of `width` bits from `at` that is in bounds: its position,
    /// the bits before it and its width.
    fn visible(&self, at: i64, width: u32) -> Option<(u32, u32, u32)> {
        let start = at.max(self.bounds.0);
        let end = at.saturating_add(i64::from(width)).min(self.bounds.1);
        let part = u32::try_from(end.checked_sub(start)?).ok()?;
        let skipped = u32::try_from(start.checked_sub(at)?).ok()?;
        (part > 0).then_some((u32::try_from(start).ok()?, skipped, part))
    }
}

struct Run {
    index: V,
    /// Width of the index expression.
    width: u32,
    signed: bool,
    /// The values the index can have.
    values: Range,
    stride: i64,
}

#[derive(Default)]
struct Exec<'a> {
    /// The design and the instance the process is in.
    design: Option<(&'a Design, InstanceId)>,
    /// The process.
    span: Option<Span>,
    /// What the functions called so far read besides their arguments.
    outside: HashMap<String, Rc<Vec<Bits>>>,
    unfollowed: Vec<(Span, String)>,
    /// Whether the process runs on a clock edge.
    clocked: bool,
    /// Whether a `break`, `return` or the like skipped statements.
    guarded: bool,
    blk: State,
    nba: State,
    path: Vec<V>,
    mem: Vec<MemWrite>,
    tasks: Vec<Node>,
    reads: BTreeSet<SignalId>,
    loops: Vec<Span>,
}

impl Exec<'_> {
    fn total(&self, sig: SignalId) -> u32 {
        self.design
            .map_or(0, |(d, _)| crate::dataflow::total_width(d, sig))
    }

    /// The bits of signals that function `name` reads by name, also through
    /// the functions it calls.
    fn outside(&mut self, name: &str) -> Rc<Vec<Bits>> {
        if let Some(found) = self.outside.get(name) {
            return Rc::clone(found);
        }
        let mut found: Vec<Bits> = Vec::new();
        let mut called = vec![name.to_string()];
        let mut next = 0;
        while let (Some(name), Some((design, inst))) = (called.get(next).cloned(), self.design) {
            next += 1;
            let functions = &design[inst].functions;
            let Some(f) = functions.iter().find(|f| f.name == name) else {
                continue;
            };
            exprs(&f.body, &mut |e| {
                let range = match &e.kind {
                    ExprKind::Signal { signal, lsb, .. } => (*signal, *lsb, e.width),
                    ExprKind::Dynamic { signal, .. } => (*signal, 0, self.total(*signal)),
                    ExprKind::Call(name, _) if !called.contains(name) => {
                        called.push(name.clone());
                        return;
                    }
                    _ => return,
                };
                if !found.contains(&range) {
                    found.push(range);
                }
            });
        }
        let found = Rc::new(found);
        self.outside.insert(name.to_string(), Rc::clone(&found));
        found
    }

    fn place(&mut self, e: &ir::Expr) -> Option<Place> {
        let at = |key, total, lsb: u32, width: u32| Place {
            key,
            total,
            bias: i64::from(lsb),
            runs: Vec::new(),
            inner: 0,
            word: 0,
            bounds: (i64::from(lsb), i64::from(lsb) + i64::from(width)),
        };
        let (base, index, stride, bias) = match &e.kind {
            ExprKind::Signal { signal, lsb, .. } => {
                let total = self.total(*signal);
                return Some(at(Key::Sig(*signal), total, *lsb, e.width));
            }
            ExprKind::Local(name) => {
                return Some(at(Key::Local(name.clone()), e.width, 0, e.width))
            }
            ExprKind::LocalBits { name, lsb, .. } => {
                let total = lsb.saturating_add(e.width);
                return Some(at(Key::Local(name.clone()), total, *lsb, e.width));
            }
            ExprKind::Slice { base, lsb, .. } => {
                let mut p = self.place(base)?;
                p.bias += i64::from(*lsb);
                p.inner = p.inner.saturating_add(*lsb);
                if p.runs.is_empty() {
                    p.narrow(e.width);
                }
                return Some(p);
            }
            ExprKind::Dynamic {
                signal,
                index,
                stride,
                bias,
                ..
            } => {
                let total = self.total(*signal);
                (at(Key::Sig(*signal), total, 0, total), index, stride, bias)
            }
            ExprKind::Select {
                base,
                index,
                stride,
                bias,
                ..
            } => (self.place(base)?, index, stride, bias),
            _ => return None,
        };
        let mut p = base;
        p.bias += bias;
        let run = Run {
            index: self.eval(index),
            width: index.width,
            signed: index.signed,
            values: Range::of(index),
            stride: *stride,
        };
        if p.runs.is_empty() {
            p.word = e.width;
            p.inner = 0;
        }
        let known = match &run.index.kind {
            Kind::Const(c) => c.to_i64(),
            _ => None,
        };
        match known {
            Some(k) if !p.runs.is_empty() || !self.clocked => {
                p.bias = p.bias.saturating_add(k.saturating_mul(*stride));
                if p.runs.is_empty() {
                    p.narrow(e.width);
                }
            }
            _ => p.runs.push(run),
        }
        Some(p)
    }

    /// Writes `width` bits at a place behind run-time indexes. In a clocked
    /// process that is a write to a memory; elsewhere the variable's value
    /// changes at every position the index can take.
    fn write_place(&mut self, p: Place, width: u32, v: V, src: u32, blocking: bool) {
        let Place {
            ref key,
            total,
            bias,
            ref runs,
            inner,
            word,
            ..
        } = p;
        if let (Key::Sig(sig), Some(first), true) = (key, runs.first(), self.clocked) {
            let (lsb, width, data) = match &runs[1..] {
                [] => (inner, width, v),
                more => {
                    let mut args = vec![v];
                    args.extend(more.iter().map(|r| Rc::clone(&r.index)));
                    (0, word, val(Kind::Unknown(args)))
                }
            };
            self.mem.push(MemWrite {
                sig: *sig,
                addr: to_node(&first.index),
                lsb,
                width,
                data: to_node(&data),
                conds: self.path.iter().map(to_node).collect(),
            });
            return;
        }
        let v = cut(v, 0, width, src);
        let write_to = |me: &mut Self, at: u32, w: u32, v: V| {
            let state = if blocking { &mut me.blk } else { &mut me.nba };
            write(state, key.clone(), at, w, v);
        };
        let run = match runs.as_slice() {
            [] => {
                if let Some((at, skipped, part)) = p.visible(bias, width) {
                    write_to(self, at, part, cut(v, skipped, part, width));
                }
                return;
            }
            [run] => run,
            _ => {
                let old = self.pending(key, 0, total, blocking);
                let mut args = vec![old, v];
                args.extend(runs.iter().map(|r| Rc::clone(&r.index)));
                write_to(self, 0, total, val(Kind::Unknown(args)));
                return;
            }
        };
        // The indexes whose bits end after the first bit in bounds and start
        // before the last one.
        let low = p.bounds.0 - i64::from(width) + 1 - bias;
        let high = p.bounds.1 - 1 - bias;
        let step = run.stride.saturating_abs().max(1);
        let down = run.stride < 0;
        let (from, to) = if down {
            (-high.div_euclid(step), (-low).div_euclid(step))
        } else {
            (-(-low).div_euclid(step), high.div_euclid(step))
        };
        let mut indexes = run.values.within(from, to);
        let in_order = || match down {
            true => indexes.next_back(),
            false => indexes.next(),
        };
        let positions: Vec<(i64, (u32, u32, u32))> = std::iter::from_fn(in_order)
            .filter_map(|k| Some((k, p.visible(bias + k * run.stride, width)?)))
            .take(MAX_POSITIONS + 1)
            .collect();
        if positions.len() > MAX_POSITIONS {
            let old = self.pending(key, 0, total, blocking);
            let args = vec![old, Rc::clone(&run.index), v];
            write_to(self, 0, total, val(Kind::Unknown(args)));
            return;
        }
        for (k, (at, skipped, part)) in positions {
            let here = LogicVec::from_i64(run.width.max(1), k, run.signed);
            let hit = fold(val(Kind::Op {
                op: "==".into(),
                args: vec![Rc::clone(&run.index), val(Kind::Const(here))],
                width: 1,
                signed: run.signed,
            }));
            let old = self.pending(key, at, part, blocking);
            let new = cut(Rc::clone(&v), skipped, part, width);
            write_to(self, at, part, mux(&hit, Some(new), Some(old), false));
        }
    }

    /// The value bits have so far from this process, `hold` where it has
    /// not assigned them.
    fn pending(&self, key: &Key, lsb: u32, width: u32, blocking: bool) -> V {
        let state = if blocking { &self.blk } else { &self.nba };
        pieces(state.get(key), lsb, width, &|_, _| match key {
            Key::Sig(_) => val(Kind::Hold),
            Key::Local(_) => val(Kind::Unknown(Vec::new())),
        })
    }

    fn select(&mut self, e: &ir::Expr) -> V {
        let (stride, bias) = match &e.kind {
            ExprKind::Dynamic { stride, bias, .. } | ExprKind::Select { stride, bias, .. } => {
                (*stride, *bias)
            }
            _ => (0, 0),
        };
        let (index, base, from) = match &e.kind {
            ExprKind::Dynamic { signal, index, .. } => {
                self.reads.insert(*signal);
                if !self.blk.contains_key(&Key::Sig(*signal)) {
                    let index = self.eval(index);
                    if !matches!(index.kind, Kind::Const(_)) {
                        return val(Kind::Dynamic {
                            sig: *signal,
                            index,
                            width: e.width,
                            stride,
                            bias,
                        });
                    }
                }
                let total = self.total(*signal);
                (index, self.read(&Key::Sig(*signal), 0, total), total)
            }
            ExprKind::Select { base, index, .. } => (index, self.eval(base), base.width),
            _ => return val(Kind::Unknown(Vec::new())),
        };
        let index = self.eval(index);
        if let Kind::Const(c) = &index.kind {
            let at = c
                .to_i64()
                .and_then(|k| k.checked_mul(stride)?.checked_add(bias));
            return part_of(base, at, e.width, from);
        }
        val(Kind::Select {
            base,
            index,
            width: e.width,
            stride,
            bias,
        })
    }

    fn eval(&mut self, e: &ir::Expr) -> V {
        self.eval_in(e, e.width, e.signed)
    }

    /// `e` as an operand of `width` bits, or its own when it has more, and
    /// of signedness `signed` (LRM 11.6.1, 11.8.2). Only operands of
    /// operators stay narrower than that.
    fn eval_in(&mut self, e: &ir::Expr, width: u32, signed: bool) -> V {
        let v = self.eval_any(e, width.max(e.width), signed);
        match signed {
            true => exact(v, e.width),
            false => v,
        }
    }

    fn eval_any(&mut self, e: &ir::Expr, width: u32, signed: bool) -> V {
        match &e.kind {
            ExprKind::Const(v) => val(Kind::Const(v.clone())),
            ExprKind::Signal {
                signal: sig, lsb, ..
            } => {
                self.reads.insert(*sig);
                self.read(&Key::Sig(*sig), *lsb, e.width)
            }
            ExprKind::Dynamic { .. } | ExprKind::Select { .. } => self.select(e),
            ExprKind::Slice { base, lsb, .. } => {
                let v = self.eval(base);
                cut(v, *lsb, e.width, base.width)
            }
            ExprKind::Local(n) => self.read(&Key::Local(n.clone()), 0, e.width),
            ExprKind::LocalBits { name, lsb, .. } => {
                self.read(&Key::Local(name.clone()), *lsb, e.width)
            }
            ExprKind::Unary(op, a) => {
                use ir::UnaryOp as U;
                let value = matches!(op, U::Plus | U::Neg | U::Not);
                let (a, width) = match value {
                    true => (self.eval_in(a, width, signed), width),
                    false => (exact(self.eval(a), a.width), 1),
                };
                fold(val(Kind::Op {
                    op: op.as_str().into(),
                    args: vec![a],
                    width,
                    signed: signed && value,
                }))
            }
            ExprKind::Binary(op, a, b) => {
                use ir::BinaryOp as B;
                let (args, width, signed) = match op {
                    B::Shl | B::Shr | B::AShl | B::AShr | B::Pow => {
                        let a = self.eval_in(a, width, signed);
                        (vec![a, self.eval(b)], width, signed)
                    }
                    B::LogAnd | B::LogOr => (vec![self.eval(a), self.eval(b)], 1, false),
                    B::Eq
                    | B::Ne
                    | B::CaseEq
                    | B::CaseNe
                    | B::WildEq
                    | B::WildNe
                    | B::Lt
                    | B::Le
                    | B::Gt
                    | B::Ge => {
                        let signed = a.signed && b.signed;
                        let w = a.width.max(b.width);
                        let args = vec![self.eval_in(a, w, signed), self.eval_in(b, w, signed)];
                        (args, 1, signed)
                    }
                    _ => {
                        let a = self.eval_in(a, width, signed);
                        (vec![a, self.eval_in(b, width, signed)], width, signed)
                    }
                };
                fold(val(Kind::Op {
                    op: op.as_str().into(),
                    args,
                    width,
                    signed,
                }))
            }
            ExprKind::Cond(c, a, b) => {
                let c = self.eval(c);
                let mut branch = |x: &ir::Expr| {
                    let v = self.eval_in(x, width, signed);
                    extend_leaf(v, x, width, signed)
                };
                match truth(&c) {
                    Some(true) => branch(a),
                    Some(false) => branch(b),
                    None => {
                        let then = branch(a);
                        let els = branch(b);
                        val(Kind::Mux {
                            cond: c,
                            then,
                            els,
                            parallel: false,
                        })
                    }
                }
            }
            ExprKind::Concat(v) => {
                let parts = v.iter().map(|x| exact(self.eval(x), x.width));
                concat(parts.collect(), e.width)
            }
            ExprKind::Replicate(n, x) => val(Kind::Op {
                op: format!("{{{n}{{}}}}"),
                args: vec![exact(self.eval(x), x.width)],
                width: e.width,
                signed: false,
            }),
            ExprKind::Call(name, args) => {
                let mut args: Vec<V> = args.iter().map(|x| self.eval(x)).collect();
                if !name.starts_with('$') {
                    let known = self.design.is_none_or(|(design, inst)| {
                        design[inst].functions.iter().any(|f| f.name == *name)
                    });
                    if !known {
                        let what =
                            format!("call of '{name}' is not followed, what it reads is missing");
                        self.unfollowed.push((e.span, what));
                    }
                    for &(sig, lsb, width) in self.outside(name).iter() {
                        self.reads.insert(sig);
                        args.push(self.read(&Key::Sig(sig), lsb, width));
                    }
                }
                val(Kind::Op {
                    op: name.clone(),
                    args,
                    width: e.width,
                    signed: e.signed,
                })
            }
            ExprKind::Opaque(v) => val(Kind::Unknown(v.iter().map(|x| self.eval(x)).collect())),
            _ => {
                let reads = e.signals();
                self.reads.extend(reads.iter().copied());
                val(Kind::Unknown(
                    reads
                        .into_iter()
                        .map(|sig| {
                            val(Kind::Signal {
                                sig,
                                lsb: 0,
                                width: u32::MAX,
                            })
                        })
                        .collect(),
                ))
            }
        }
    }

    /// Bits of a variable as the process sees them now: blocking writes so
    /// far, the value at process start elsewhere.
    fn read(&self, key: &Key, lsb: u32, width: u32) -> V {
        let orig = |lo: u32, w: u32| match key {
            Key::Sig(sig) => val(Kind::Signal {
                sig: *sig,
                lsb: lo,
                width: w,
            }),
            Key::Local(_) => val(Kind::Unknown(Vec::new())),
        };
        pieces(self.blk.get(key), lsb, width, &orig)
    }

    /// The value of `e` where it is assigned to `width` bits.
    fn assigned(&mut self, e: &ir::Expr, width: u32) -> V {
        let v = self.eval_in(e, width, e.signed);
        extend_leaf(v, e, width, e.signed)
    }

    fn assign(&mut self, lhs: &[ir::Expr], rhs: &ir::Expr, blocking: bool) {
        let total: u32 = lhs.iter().map(|t| t.width).fold(0, u32::saturating_add);
        let v = self.assigned(rhs, total);
        let mut top = total;
        for t in lhs {
            let w = t.width;
            let lo = top.saturating_sub(w);
            top = lo;
            let (part, src) = if lhs.len() == 1 {
                (Rc::clone(&v), rhs.width.max(w))
            } else {
                (cut(Rc::clone(&v), lo, w, total), w)
            };
            let state = if blocking {
                &mut self.blk
            } else {
                &mut self.nba
            };
            match &t.kind {
                ExprKind::Signal {
                    signal: sig, lsb, ..
                } => write_src(state, Key::Sig(*sig), *lsb, w, part, src),
                ExprKind::Local(n) => write_src(state, Key::Local(n.clone()), 0, w, part, src),
                ExprKind::LocalBits { name, lsb, .. } => {
                    write_src(state, Key::Local(name.clone()), *lsb, w, part, src)
                }
                ExprKind::Dynamic { .. } | ExprKind::Select { .. } | ExprKind::Slice { .. } => {
                    if let Some(p) = self.place(t) {
                        self.write_place(p, w, part, src, blocking);
                    }
                }
                ExprKind::Const(_) => {}
                _ => {
                    let what = "assignment target is not followed, it has no driver";
                    self.unfollowed.push((t.span, what.into()));
                }
            }
        }
    }

    fn fork(
        &mut self,
        cond: V,
        then: &dyn Fn(&mut Exec),
        els: &dyn Fn(&mut Exec),
        parallel: bool,
        guard: bool,
    ) {
        match truth(&cond) {
            Some(true) => return then(self),
            Some(false) => return els(self),
            None => {}
        }
        let pre_b = self.blk.clone();
        let pre_n = self.nba.clone();
        self.path.push(Rc::clone(&cond));
        then(self);
        self.path.pop();
        let mut tb = std::mem::replace(&mut self.blk, pre_b.clone());
        let mut tn = std::mem::replace(&mut self.nba, pre_n.clone());
        self.guarded |= guard;
        if guard {
            assume(&mut tb, &pre_b, &cond);
            assume(&mut tn, &pre_n, &cond);
        }
        self.path.push(not(Rc::clone(&cond)));
        els(self);
        self.path.pop();
        let eb = std::mem::take(&mut self.blk);
        let en = std::mem::take(&mut self.nba);
        self.blk = merge(&cond, &pre_b, tb, eb, parallel);
        self.nba = merge(&cond, &pre_n, tn, en, parallel);
    }

    fn case_chain(
        &mut self,
        sel: &V,
        items: &[CaseItem],
        default: Option<&Stmt>,
        kind: CaseKind,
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
        let labels: Vec<V> = first.labels.iter().map(|l| self.eval(l)).collect();
        let mut conds = labels.into_iter().map(|l| match (kind, &l.kind) {
            // LRM 12.5.1: an x in a label of a casez only matches an x.
            (CaseKind::Casez, Kind::Const(v)) if (0..v.width()).any(|i| v.get(i) == Bit::X) => {
                val(Kind::Const(LogicVec::zeros(1)))
            }
            (CaseKind::Case, _) => fold(logic("==", vec![Rc::clone(sel), l])),
            _ => fold(logic("==?", vec![Rc::clone(sel), l])),
        });
        let Some(c0) = conds.next() else {
            self.case_chain(sel, rest, default, kind, parallel, complete);
            return;
        };
        let cond = fold(conds.fold(c0, |acc, c| logic("||", vec![acc, c])));
        let body = first.body.clone();
        self.fork(
            cond,
            &|ex: &mut Exec| ex.stmt(&body),
            &|ex: &mut Exec| ex.case_chain(sel, rest, default, kind, parallel, complete),
            parallel,
            false,
        );
    }

    /// Runs the body of a loop for an unknown number of iterations: what it
    /// assigns becomes `Unknown` over all that any iteration reads.
    fn any_iterations(&mut self, body: &Stmt) {
        let before = (self.blk.clone(), self.nba.clone());
        let mut targets = Vec::new();
        assigned(body, &mut targets);
        for e in targets {
            let Some((key, lsb, width)) = self.extent(e) else {
                continue;
            };
            let segs = before.0.get(&key).into_iter().flatten();
            let old: Vec<&V> = segs.map(|s| &s.val).collect();
            write(&mut self.blk, key, lsb, width, unknown_over(&old));
        }
        let start = (self.blk.clone(), self.nba.clone());
        self.stmt(body);
        let after = (
            std::mem::replace(&mut self.blk, before.0),
            std::mem::replace(&mut self.nba, before.1),
        );
        let blk = fresh(&start.0, &after.0);
        let nba = fresh(&start.1, &after.1);
        let vals: Vec<&V> = blk.iter().chain(&nba).map(|(_, s)| &s.val).collect();
        let unknown = match &unknown_over(&vals).kind {
            Kind::Unknown(args) => {
                let kept = args.iter().filter(|a| !matches!(a.kind, Kind::Hold));
                val(Kind::Unknown(kept.cloned().collect()))
            }
            _ => return,
        };
        for (state, pieces) in [(&mut self.blk, blk), (&mut self.nba, nba)] {
            for (key, s) in pieces {
                write(state, key, s.lsb, s.width, Rc::clone(&unknown));
            }
        }
    }

    /// The bits of a variable that an assignment to `e` can change.
    fn extent(&self, e: &ir::Expr) -> Option<(Key, u32, u32)> {
        match &e.kind {
            ExprKind::Signal { signal, lsb, .. } => Some((Key::Sig(*signal), *lsb, e.width)),
            ExprKind::Local(name) => Some((Key::Local(name.clone()), 0, e.width)),
            ExprKind::LocalBits { name, lsb, .. } => {
                Some((Key::Local(name.clone()), *lsb, e.width))
            }
            ExprKind::Dynamic { signal, .. } => Some((Key::Sig(*signal), 0, self.total(*signal))),
            ExprKind::Slice { base, .. } | ExprKind::Select { base, .. } => self.extent(base),
            _ => None,
        }
    }

    fn stmt(&mut self, s: &Stmt) {
        match s {
            Stmt::Assign {
                lhs, rhs, blocking, ..
            } => self.assign(lhs, rhs, *blocking),
            Stmt::If {
                cond,
                then_branch: then,
                else_branch: els,
                qualifier,
                ..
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
                    is_guard(cond),
                );
            }
            Stmt::Case {
                selector: sel,
                items,
                default,
                kind,
                qualifier,
                full,
                ..
            } => {
                let s = self.eval(sel);
                let labels: Vec<&ir::Expr> = items.iter().flat_map(|i| &i.labels).collect();
                let complete = *full || (*kind == CaseKind::Case && covers_all(&labels, sel.width));
                let parallel = matches!(qualifier, Qualifier::Unique | Qualifier::Unique0);
                self.case_chain(&s, items, default.as_deref(), *kind, parallel, complete);
            }
            Stmt::Block(v) => {
                for x in v {
                    self.stmt(x);
                }
            }
            Stmt::Loop { body, span, .. } => {
                self.loops.push(*span);
                self.any_iterations(body);
            }
            Stmt::Call(name, args) => {
                if !name.starts_with('$') {
                    let span = args.first().map(|a| a.span).or(self.span);
                    let what =
                        format!("call of '{name}' is not followed, what it assigns has no driver");
                    self.unfollowed.extend(span.map(|s| (s, what)));
                }
                for a in args {
                    let v = self.eval(a);
                    self.tasks.push(to_node(&v));
                }
            }
            _ => {}
        }
    }
}
