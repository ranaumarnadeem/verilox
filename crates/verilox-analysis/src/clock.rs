// SPDX-License-Identifier: Apache-2.0
use verilox_elab::ir::{Edge, Event, Expr, ExprKind, Process, Stmt, UnaryOp};
use verilox_elab::{Design, InstanceId, SignalId};

use crate::exec;
use crate::node::{ByPart, Node, NodeRef};

/// What clocks a register or a memory write.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Clock {
    /// The bit whose edge triggers. An inverted clock is given as the bit it
    /// inverts, with the opposite edge.
    pub value: NodeRef,
    /// Edge.
    pub edge: Edge,
}

impl Clock {
    fn of(design: &Design, instance: InstanceId, event: &Event) -> Clock {
        let mut expr = &event.expr;
        let mut edge = event.edge;
        while let ExprKind::Unary(op, inner) = &expr.kind {
            let inverts = match op {
                UnaryOp::Not => true,
                UnaryOp::LogNot => inner.width == 1,
                _ => false,
            };
            if !inverts {
                break;
            }
            edge = match edge {
                Edge::Pos => Edge::Neg,
                Edge::Neg => Edge::Pos,
                other => other,
            };
            expr = inner;
        }
        // LRM 9.4.2: an edge is detected on the least significant bit.
        let value = exec::value(design, instance, expr);
        let value = match &*value {
            Node::Signal { signal, lsb, .. } => NodeRef::from(Node::Signal {
                signal: *signal,
                lsb: *lsb,
                width: 1,
            }),
            _ => exec::slice(value, 0, 1, expr.width),
        };
        Clock { value, edge }
    }

    /// The signal and the bit of it that is the clock, unless the clock is
    /// computed from other signals.
    pub fn signal(&self) -> Option<(SignalId, u32)> {
        signal_bit(&self.value)
    }
}

fn signal_bit(n: &Node) -> Option<(SignalId, u32)> {
    match n {
        Node::Signal {
            signal,
            lsb,
            width: 1,
        } => Some((*signal, *lsb)),
        Node::Slice {
            base,
            lsb: at,
            width: 1,
        } => match &**base {
            Node::Signal { signal, lsb, .. } => Some((*signal, lsb.saturating_add(*at))),
            _ => None,
        },
        _ => None,
    }
}

/// The edges a process waits for: its clock, and its asynchronous controls,
/// which are the ones its body tests.
#[derive(Default)]
pub(crate) struct Timing {
    pub clock: Option<Clock>,
    controls: Vec<Clock>,
}

impl Timing {
    /// `values` are what the process assigns, `conds` the conditions of its
    /// memory writes.
    pub fn new<'a>(
        design: &Design,
        instance: InstanceId,
        p: &Process,
        values: impl Iterator<Item = &'a NodeRef>,
        conds: impl Iterator<Item = &'a NodeRef>,
    ) -> Timing {
        let mut edges: Vec<Clock> = Vec::new();
        for e in p.events.iter().filter(|e| e.edge != Edge::Any) {
            let c = Clock::of(design, instance, e);
            match edges.iter_mut().find(|x| x.value == c.value) {
                Some(x) if x.edge != c.edge => x.edge = Edge::Both,
                Some(_) => {}
                None => edges.push(c),
            }
        }
        let mut controls = Vec::new();
        if edges.len() > 1 {
            conds.for_each(|c| take_controls(c, &mut edges, &mut controls));
            for v in values {
                mux_conds(v, &mut |c| take_controls(c, &mut edges, &mut controls));
            }
            // A test whose branches assign the same value is in no value.
            stmt_conds(&p.body, &mut |c| {
                let cond = exec::value(design, instance, c);
                take_controls(&cond, &mut edges, &mut controls);
            });
        }
        let clock = if edges.len() == 1 { edges.pop() } else { None };
        Timing { clock, controls }
    }

    /// Whether `cond` tests asynchronous controls and nothing else.
    pub fn is_control(&self, cond: &NodeRef) -> bool {
        tested(cond, &self.controls).is_some_and(|t| !t.is_empty())
    }
}

/// Moves the edges `cond` tests to `controls`, but never the last one, which
/// is the clock.
fn take_controls(cond: &NodeRef, edges: &mut Vec<Clock>, controls: &mut Vec<Clock>) {
    let known = controls.len();
    let all: Vec<Clock> = controls.iter().chain(edges.iter()).cloned().collect();
    let mut found: Vec<usize> = tested(cond, &all).unwrap_or_default();
    found.retain(|&i| i >= known);
    found.sort_unstable();
    found.dedup();
    if found.len() < edges.len() {
        for i in found.into_iter().rev() {
            controls.push(edges.remove(i - known));
        }
    }
}

fn mux_conds(n: &NodeRef, f: &mut impl FnMut(&NodeRef)) {
    let mut seen: ByPart<()> = ByPart::default();
    let mut open = vec![n];
    while let Some(n) = open.pop() {
        if let Node::Mux {
            cond,
            then_value,
            else_value,
            ..
        } = &**n
        {
            if n.part().is_none_or(|p| seen.insert(p, ()).is_none()) {
                f(cond);
                open.extend([else_value, then_value]);
            }
        }
    }
}

fn stmt_conds(s: &Stmt, f: &mut impl FnMut(&Expr)) {
    match s {
        Stmt::If {
            cond,
            then_branch,
            else_branch,
            ..
        } => {
            f(cond);
            stmt_conds(then_branch, f);
            if let Some(e) = else_branch {
                stmt_conds(e, f);
            }
        }
        Stmt::Case { items, default, .. } => {
            items.iter().for_each(|i| stmt_conds(&i.body, f));
            if let Some(d) = default {
                stmt_conds(d, f);
            }
        }
        Stmt::Block(v) => v.iter().for_each(|s| stmt_conds(s, f)),
        Stmt::Loop { body, .. } => stmt_conds(body, f),
        _ => {}
    }
}

/// Which of `edges` a condition reads; `None` when it reads anything else.
fn tested(cond: &NodeRef, edges: &[Clock]) -> Option<Vec<usize>> {
    let mut out = Vec::new();
    let mut seen: ByPart<()> = ByPart::default();
    let mut open = vec![cond];
    while let Some(n) = open.pop() {
        let bit = signal_bit(n);
        let same = |e: &Clock| e.value == *n || (bit.is_some() && e.signal() == bit);
        if let Some(i) = edges.iter().position(same) {
            out.push(i);
            continue;
        }
        match &**n {
            Node::Const(_) => {}
            Node::Op { .. } | Node::Slice { .. } | Node::Mux { .. } => {
                if n.part().is_none_or(|p| seen.insert(p, ()).is_none()) {
                    open.extend(n.operands().rev());
                }
            }
            _ => return None,
        }
    }
    Some(out)
}
