// SPDX-License-Identifier: Apache-2.0
//! Pulls and weak drivers, which count where the other drivers of a net are z
//! (LRM 28.10, 28.12).

use std::collections::HashMap;

use verilox_const::{Bit, LogicVec};
use verilox_diag::Code;
use verilox_span::Span;

use crate::check::{concat_parts, targets, written};
use crate::elab::Elab;
use crate::internal::connected;
use crate::ir::{Expr, ExprKind, Process, ProcessKind, SignalId, Stmt};
use crate::lower::{concat, slice_expr};
use crate::release::{subtree, Releases};
use crate::{Direction, Instance, InstanceId, InstanceKind, Instances};

/// How often the value of a pull may be repeated in the branches of the other
/// drivers.
const MAX_COPIES: usize = 64;

/// A process that gives way to the other drivers of its net.
pub(crate) struct Pull {
    instance: InstanceId,
    span: Span,
    kind: PullKind,
}

/// When a weak driver gives way.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum PullKind {
    /// With each value.
    Always,
    /// With one value only, such as `(strong0, weak1)`.
    OneValue,
}

impl Pull {
    pub(crate) fn new(instance: InstanceId, span: Span, kind: PullKind) -> Pull {
        Pull {
            instance,
            span,
            kind,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum By {
    Process(usize),
    /// An output of an instance, with the signal of the port if it has one.
    Child(Option<SignalId>),
}

/// Bits `low..end` of a net that something drives.
struct Drive {
    by: By,
    low: u32,
    end: u32,
}

/// An instance with what drives its nets.
struct Nets<'a> {
    instances: &'a Instances,
    id: InstanceId,
    /// The processes that give way to others.
    weak: Vec<usize>,
    drives: HashMap<SignalId, Vec<Drive>>,
    releases: Releases,
    copies: usize,
}

impl Elab<'_> {
    /// Gives each pull and weak driver of the instance its value where the
    /// other drivers of the net are z, and z elsewhere.
    pub(crate) fn weak_pulls(&mut self, id: InstanceId) {
        let all = std::mem::take(&mut self.pulls);
        let (pulls, others): (Vec<Pull>, _) = all.into_iter().partition(|p| p.instance == id);
        self.pulls = others;
        if pulls.is_empty() {
            return;
        }
        let kinds: HashMap<Span, PullKind> = pulls.iter().map(|p| (p.span, p.kind)).collect();
        let kind = |p: &Process| kinds.get(&p.span).copied();
        for net in held(&self.instances[id], &kind) {
            self.instances[id].held.push(net);
        }
        let mut nets = Nets::new(&self.instances, id, |p| kind(p).is_some());
        let weak = nets.weak.iter().copied();
        let shared: Vec<usize> = weak.filter(|&k| nets.is_shared(k)).collect();
        let processes = &self.instances[id].processes;
        let values = shared.iter().map(|&k| match kind(&processes[k]) {
            Some(PullKind::OneValue) => None,
            _ => nets.value(k),
        });
        let values: Vec<Option<Expr>> = values.collect();
        for (k, value) in shared.into_iter().zip(values).rev() {
            let p = &mut self.instances[id].processes[k];
            let span = p.span;
            let Stmt::Assign { rhs, .. } = &mut p.body else {
                continue;
            };
            match value {
                // It never counts.
                Some(e) if is_z(&e) => {
                    self.instances[id].processes.remove(k);
                }
                Some(e) => *rhs = e,
                None => {
                    let what = match rhs.kind {
                        ExprKind::Const(_) => "pull",
                        _ => "weak driver",
                    };
                    let mut parts = vec![filled(rhs.width, Bit::Z, rhs.span)];
                    parts.extend((what != "pull").then(|| rhs.clone()));
                    rhs.kind = ExprKind::Opaque(parts);
                    let message = format!(
                        "{what} on a net with other drivers is not followed, \
                         what the net is without them is unknown"
                    );
                    self.diag(Code::Unfollowed, Some(span), message);
                }
            }
        }
    }
}

impl<'a> Nets<'a> {
    fn new(
        instances: &'a Instances,
        id: InstanceId,
        is_weak: impl Fn(&Process) -> bool,
    ) -> Nets<'a> {
        let inst = &instances[id];
        let mut nets = Nets {
            instances,
            id,
            weak: Vec::new(),
            drives: HashMap::new(),
            releases: Releases::default(),
            copies: 0,
        };
        for (k, p) in inst.processes.iter().enumerate() {
            if is_weak(p) {
                nets.weak.push(k);
            }
            let mut out = Vec::new();
            targets(&p.body, &mut out);
            out.iter().for_each(|(e, _)| nets.add(By::Process(k), e));
        }
        for &c in &inst.children {
            let child = &instances[c];
            for (conn, port, signal) in connected(child) {
                let is_module = child.kind == InstanceKind::Module;
                let direction = port.map(|p| p.direction).filter(|_| is_module);
                let signal = match direction {
                    Some(Direction::Out) => signal.map(|at| SignalId::new(c, at)),
                    Some(Direction::In) => continue,
                    _ => None,
                };
                if let Some(e) = &conn.expr {
                    nets.add(By::Child(signal), e);
                }
            }
        }
        nets
    }

    fn inst(&self) -> &'a Instance {
        &self.instances[self.id]
    }

    fn written(&self, e: &Expr) -> Option<(SignalId, u32, u32)> {
        let width = |s: SignalId| {
            let signals = &self.instances[s.instance()].signals;
            signals.get(s.index()).map_or(0, |x| x.ty.width())
        };
        written(e, &width)
    }

    fn add(&mut self, by: By, e: &Expr) {
        for part in concat_parts(e) {
            if let Some((signal, low, width)) = self.written(part) {
                let end = low.saturating_add(width);
                let drives = self.drives.entry(signal).or_default();
                drives.push(Drive { by, low, end });
            }
        }
    }

    /// Whether something outside the instance can drive a net too.
    fn is_outside(&self, signal: SignalId) -> bool {
        let inst = self.inst();
        let name = inst.signals.get(signal.index()).map(|s| &s.name);
        let port = name.and_then(|n| inst.port(n));
        let mut joined = inst.joined.iter().flat_map(|j| j.sides.iter().flatten());
        port.is_some_and(|p| matches!(p.direction, Direction::In | Direction::InOut))
            || joined.any(|e| self.written(e).is_some_and(|w| w.0 == signal))
    }

    /// The other drivers of bits `low..end` of a net that the process `k`
    /// drives.
    fn others(&self, k: usize, signal: SignalId, low: u32, end: u32) -> Vec<&Drive> {
        let drives = self.drives.get(&signal).into_iter().flatten();
        let others = drives.filter(|d| d.by != By::Process(k) && d.low < end && low < d.end);
        others.collect()
    }

    /// Whether the process `k` is not the only driver of its net.
    fn is_shared(&self, k: usize) -> bool {
        let mut out = Vec::new();
        targets(&self.inst().processes[k].body, &mut out);
        let parts = out.into_iter().flat_map(|(e, _)| concat_parts(e));
        parts
            .filter_map(|e| self.written(e))
            .any(|(s, low, width)| {
                let end = low.saturating_add(width);
                self.is_outside(s) || !self.others(k, s, low, end).is_empty()
            })
    }

    /// The value of the process `k` beside the other drivers, or `None` when
    /// it is not known where they are z.
    fn value(&mut self, k: usize) -> Option<Expr> {
        self.copies = 0;
        let (lhs, rhs) = self.assign(k)?;
        let mut top = rhs.width;
        let mut values = Vec::new();
        for part in lhs.iter().flat_map(concat_parts) {
            let (signal, low, end) = self.exactly(part)?;
            top = top.checked_sub(part.width)?;
            if self.is_outside(signal) {
                return None;
            }
            let others = self.others(k, signal, low, end);
            let others: Vec<(By, u32, u32)> = others.iter().map(|d| (d.by, d.low, d.end)).collect();
            let edges = others.iter().flat_map(|d| [d.1, d.2]);
            let mut cuts: Vec<u32> = edges.filter(|c| (low..end).contains(c)).collect();
            cuts.extend([low, end]);
            cuts.sort_unstable();
            cuts.dedup();
            for (&from, &to) in cuts.iter().zip(&cuts[1..]).rev() {
                let mut value = slice_expr(rhs, top + from - low, to - from);
                for (by, ..) in others.iter().filter(|d| d.1 < to && from < d.2) {
                    value = self.beside(k, *by, value)?;
                }
                values.push(value);
            }
        }
        if top > 0 {
            return None;
        }
        match values.iter().all(is_z) {
            true => Some(filled(rhs.width, Bit::Z, rhs.span)),
            false => Some(concat(values, rhs.span)),
        }
    }

    fn assign(&self, k: usize) -> Option<(&'a [Expr], &'a Expr)> {
        let p = &self.inst().processes[k];
        match &p.body {
            Stmt::Assign { lhs, rhs, .. } if p.kind == ProcessKind::Continuous => Some((lhs, rhs)),
            _ => None,
        }
    }

    /// The bits that `e` stands for, when they do not change.
    fn exactly(&self, e: &Expr) -> Option<(SignalId, u32, u32)> {
        let mut base = e;
        while let ExprKind::Slice { base: inner, .. } = &base.kind {
            base = inner;
        }
        let (signal, low, width) = self.written(e)?;
        matches!(base.kind, ExprKind::Signal { .. })
            .then(|| (signal, low, low.saturating_add(width)))
    }

    /// `value` of the process `k` where the driver `by` is z.
    fn beside(&mut self, k: usize, by: By, value: Expr) -> Option<Expr> {
        let off = filled(value.width, Bit::Z, value.span);
        let other = match by {
            By::Child(port) => {
                let port = port?;
                let below: Vec<InstanceId> = subtree(self.instances, port.instance()).collect();
                let can_be_z = self.releases.can_be_z(self.instances, below, port);
                return (!can_be_z).then_some(off);
            }
            By::Process(other) => other,
        };
        let (lhs, rhs) = self.assign(other)?;
        if !self.weak.contains(&other) {
            let mut parts = lhs.iter().flat_map(concat_parts);
            let is_fixed = parts.all(|e| self.exactly(e).is_some());
            return is_fixed.then(|| self.where_z(rhs, &value))?;
        }
        // Pulls to the same value are one.
        let own = self.assign(k)?.1;
        let is_same = level(own)? == level(rhs)?;
        is_same.then_some(if other < k { off } else { value })
    }

    /// `value` where `e` is z, and z where it is not.
    fn where_z(&mut self, e: &Expr, value: &Expr) -> Option<Expr> {
        if is_z(e) {
            self.copies += 1;
            return (self.copies <= MAX_COPIES).then(|| value.clone());
        }
        if !self.releases.has_z(self.instances, e) {
            return Some(filled(value.width, Bit::Z, value.span));
        }
        let ExprKind::Cond(c, a, b) = &e.kind else {
            return None;
        };
        let (a, b) = (self.where_z(a, value)?, self.where_z(b, value)?);
        if is_z(&a) && is_z(&b) {
            return Some(a);
        }
        Some(Expr {
            kind: ExprKind::Cond(c.clone(), Box::new(a), Box::new(b)),
            width: value.width,
            signed: false,
            span: value.span,
        })
    }
}

/// The numbers of the nets that a constant pulls as a whole.
fn held(inst: &Instance, weak: &impl Fn(&Process) -> Option<PullKind>) -> Vec<usize> {
    let pulls = inst.processes.iter();
    let pulls = pulls.filter(|p| weak(p) == Some(PullKind::Always));
    let net = |p: &Process| {
        let Stmt::Assign { lhs, rhs, .. } = &p.body else {
            return None;
        };
        let (ExprKind::Const(v), [target]) = (&rhs.kind, lhs.as_slice()) else {
            return None;
        };
        let ExprKind::Signal { signal, lsb: 0 } = target.kind else {
            return None;
        };
        let has_z = (0..v.width()).any(|i| v.get(i) == Bit::Z);
        let net = inst.signals.get(signal.index())?;
        (!has_z && net.ty.width() == target.width).then(|| signal.index())
    };
    pulls.filter_map(net).collect()
}

pub(crate) fn filled(width: u32, bit: Bit, span: Span) -> Expr {
    Expr {
        kind: ExprKind::Const(LogicVec::fill(width, bit)),
        width,
        signed: false,
        span,
    }
}

fn is_z(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Const(v) => (0..v.width()).all(|i| v.get(i) == Bit::Z),
        ExprKind::Replicate(_, e) => is_z(e),
        ExprKind::Concat(parts) => parts.iter().all(is_z),
        _ => false,
    }
}

/// The value that all bits of a constant have.
fn level(e: &Expr) -> Option<Bit> {
    let ExprKind::Const(v) = &e.kind else {
        return None;
    };
    let first = (v.width() > 0).then(|| v.get(0))?;
    (0..v.width()).all(|i| v.get(i) == first).then_some(first)
}
