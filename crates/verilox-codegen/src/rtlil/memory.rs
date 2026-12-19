// SPDX-License-Identifier: Apache-2.0
use std::collections::HashMap;

use verilox_const::LogicVec;
use verilox_elab::ir::{Edge, Expr, ExprKind, Process, ProcessKind, Stmt};
use verilox_elab::{Design, Direction, InstanceId, SignalId};

use super::stmt_exprs;

/// An unpacked array written as an RTLIL memory.
#[derive(Clone)]
pub(super) struct Memory {
    pub name: String,
    /// Width of a word.
    pub word: u32,
    /// Number of words.
    pub size: u32,
    /// The first dimension counts up, so that the word at the lowest index
    /// is in the highest bits of the flat array.
    ascending: bool,
    /// The contents it starts with, laid out as in the flat array.
    init: Option<LogicVec>,
}

impl Memory {
    /// The address `start + step * index` of the word whose lowest bit in
    /// the flat array is `bias + stride * index`.
    pub fn address(&self, stride: i64, bias: i64) -> (i64, i64) {
        let word = i64::from(self.word);
        let (start, step) = (bias.div_euclid(word), stride / word);
        if self.ascending {
            (i64::from(self.size) - 1 - start, -step)
        } else {
            (start, step)
        }
    }

    /// The contents it starts with, the word at address 0 in the lowest bits.
    pub fn contents(&self) -> Option<Vec<LogicVec>> {
        let flat = self.init.as_ref()?;
        let word = |address: u32| {
            let place = if self.ascending {
                self.size - 1 - address
            } else {
                address
            };
            flat.part_select(Some(i64::from(place) * i64::from(self.word)), self.word)
        };
        Some((0..self.size).map(word).collect())
    }

    fn holds_word(&self, width: u32, stride: i64, bias: i64) -> bool {
        let word = i64::from(self.word);
        width == self.word && stride % word == 0 && bias.rem_euclid(word) == 0
    }
}

/// The arrays of an instance that a memory can stand for: written only a
/// word or part of a word at a time, by nonblocking assignments at a
/// run-time index in processes with one clock edge, and read a word at a
/// time. `shared` are signals other modules read.
pub(super) fn memories(
    design: &Design,
    id: InstanceId,
    shared: &[usize],
) -> HashMap<SignalId, Memory> {
    let inst = &design[id];
    let mut found: HashMap<SignalId, Memory> = HashMap::new();
    for (i, s) in inst.signals.iter().enumerate() {
        let Some(&(left, right)) = s.ty.unpacked.first() else {
            continue;
        };
        let size =
            s.ty.unpacked_sizes()
                .iter()
                .copied()
                .fold(1, u32::saturating_mul);
        if size < 2 || shared.contains(&i) || inst.port(&s.name).is_some() {
            continue;
        }
        let memory = Memory {
            name: super::ident(&s.name),
            word: s.ty.width().max(1),
            size,
            ascending: left < right,
            init: None,
        };
        found.insert(SignalId::new(id, i), memory);
    }
    if found.is_empty() {
        return found;
    }
    let mut uses = Uses {
        written: HashMap::new(),
        found,
    };
    for p in &inst.processes {
        for e in &p.events {
            uses.reject_all(&e.expr);
        }
        if p.kind == ProcessKind::Initial && uses.initialize(&p.body) {
            continue;
        }
        uses.statement(&p.body, clocked(p));
        if matches!(p.kind, ProcessKind::Initial | ProcessKind::Final) {
            live_exprs(&p.body, &mut |e| uses.reject(e));
        }
    }
    for f in &inst.functions {
        uses.statement(&f.body, false);
    }
    for &c in &inst.children {
        let child = &design[c];
        for conn in &child.connections {
            let Some(e) = &conn.expr else { continue };
            let input = child
                .port(&conn.port)
                .is_some_and(|p| p.direction == Direction::In);
            if input {
                e.visit(&mut |e| uses.read(e));
            } else {
                uses.reject_all(e);
            }
        }
    }
    let Uses { written, mut found } = uses;
    found.retain(|s, _| written.contains_key(s));
    found
}

/// The truth of a condition that is a constant.
fn constant(cond: &Expr) -> Option<bool> {
    match &cond.kind {
        ExprKind::Const(v) => v.to_bool(),
        _ => None,
    }
}

/// The expressions of `s` outside branches that a constant condition rules out.
fn live_exprs(s: &Stmt, f: &mut impl FnMut(&Expr)) {
    match s {
        Stmt::If {
            cond,
            then_branch,
            else_branch,
            ..
        } => {
            cond.visit(f);
            let taken = constant(cond);
            if taken != Some(false) {
                live_exprs(then_branch, f);
            }
            if let (Some(e), false) = (else_branch, taken == Some(true)) {
                live_exprs(e, f);
            }
        }
        Stmt::Block(v) => {
            for s in v {
                live_exprs(s, f);
            }
        }
        _ => stmt_exprs(s, f),
    }
}

fn clocked(p: &Process) -> bool {
    !matches!(p.kind, ProcessKind::Initial | ProcessKind::Final)
        && matches!(p.events.as_slice(), [e] if matches!(e.edge, Edge::Pos | Edge::Neg))
}

struct Uses {
    found: HashMap<SignalId, Memory>,
    written: HashMap<SignalId, ()>,
}

impl Uses {
    /// Takes the contents of a whole array from a constant; whether `s` is
    /// such an assignment.
    fn initialize(&mut self, s: &Stmt) -> bool {
        let one = match s {
            Stmt::Block(v) => match v.as_slice() {
                [one] => one,
                _ => {
                    let all = v.iter().all(|s| self.initializes(s));
                    return all && v.iter().all(|s| self.initialize(s));
                }
            },
            s => s,
        };
        let Stmt::Assign { lhs, rhs, .. } = one else {
            return false;
        };
        let ([target], ExprKind::Const(value)) = (lhs.as_slice(), &rhs.kind) else {
            return false;
        };
        let ExprKind::Signal { signal, lsb: 0, .. } = &target.kind else {
            return false;
        };
        let Some(memory) = self.found.get_mut(signal) else {
            return false;
        };
        let whole = u64::from(memory.word) * u64::from(memory.size);
        if u64::from(target.width) != whole || u64::from(value.width()) != whole {
            return false;
        }
        memory.init = Some(value.clone());
        true
    }

    /// Whether [`Uses::initialize`] takes `s`, without taking it.
    fn initializes(&self, s: &Stmt) -> bool {
        let Stmt::Assign { lhs, rhs, .. } = s else {
            return false;
        };
        let ([target], ExprKind::Const(value)) = (lhs.as_slice(), &rhs.kind) else {
            return false;
        };
        let ExprKind::Signal { signal, lsb: 0, .. } = &target.kind else {
            return false;
        };
        self.found.get(signal).is_some_and(|m| {
            let whole = u64::from(m.word) * u64::from(m.size);
            u64::from(target.width) == whole && u64::from(value.width()) == whole
        })
    }

    fn reject(&mut self, e: &Expr) {
        if let ExprKind::Signal { signal, .. } | ExprKind::Dynamic { signal, .. } = &e.kind {
            self.found.remove(signal);
        }
    }

    fn reject_all(&mut self, e: &Expr) {
        e.visit(&mut |e| self.reject(e));
    }

    /// Checks one node of a value.
    fn read(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Signal { signal, lsb, .. } => {
                let one_word = |m: &Memory| {
                    let last = lsb.saturating_add(e.width.max(1) - 1);
                    lsb / m.word == last / m.word
                };
                if !self.found.get(signal).is_some_and(one_word) {
                    self.found.remove(signal);
                }
            }
            ExprKind::Dynamic {
                signal,
                stride,
                bias,
                ..
            } => {
                let word = |m: &Memory| m.holds_word(e.width, *stride, *bias);
                if !self.found.get(signal).is_some_and(word) {
                    self.found.remove(signal);
                }
            }
            _ => {}
        }
    }

    fn target(&mut self, e: &Expr, allowed: bool) {
        match &e.kind {
            ExprKind::Slice { base, .. } => self.target(base, allowed),
            ExprKind::Select { base, index, .. } => {
                index.visit(&mut |e| self.read(e));
                self.target(base, allowed);
            }
            ExprKind::Dynamic { signal, index, .. } => {
                index.visit(&mut |e| self.read(e));
                self.read(e);
                if allowed {
                    self.written.insert(*signal, ());
                } else {
                    self.found.remove(signal);
                }
            }
            _ => self.reject_all(e),
        }
    }

    fn statement(&mut self, s: &Stmt, clocked: bool) {
        match s {
            Stmt::Assign {
                lhs, rhs, blocking, ..
            } => {
                for e in lhs {
                    self.target(e, clocked && !blocking);
                }
                rhs.visit(&mut |e| self.read(e));
            }
            Stmt::If {
                cond,
                then_branch,
                else_branch,
                ..
            } => {
                cond.visit(&mut |e| self.read(e));
                let taken = constant(cond);
                if taken != Some(false) {
                    self.statement(then_branch, clocked);
                }
                if let (Some(s), false) = (else_branch, taken == Some(true)) {
                    self.statement(s, clocked);
                }
            }
            Stmt::Case {
                selector,
                items,
                default,
                ..
            } => {
                selector.visit(&mut |e| self.read(e));
                for i in items {
                    for l in &i.labels {
                        l.visit(&mut |e| self.read(e));
                    }
                    self.statement(&i.body, clocked);
                }
                if let Some(s) = default {
                    self.statement(s, clocked);
                }
            }
            Stmt::Block(v) => {
                for s in v {
                    self.statement(s, clocked);
                }
            }
            Stmt::Return(Some(e)) => e.visit(&mut |e| self.read(e)),
            Stmt::Null | Stmt::Return(None) => {}
            _ => stmt_exprs(s, &mut |e| self.reject(e)),
        }
    }
}
