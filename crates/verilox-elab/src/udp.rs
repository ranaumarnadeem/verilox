// SPDX-License-Identifier: Apache-2.0
//! User-defined primitives (LRM 29): what a table does for inputs of 0 and
//! 1, as logic, a latch or a flip-flop.

use std::rc::Rc;

use verilox_const::{Bit, LogicVec};
use verilox_diag::Code;
use verilox_hir::internal as ast;
use verilox_hir::DefKind;
use verilox_span::Span;
use verilox_syntax::{SyntaxKind, SyntaxNode};

use crate::elab::Elab;
use crate::ir::{BinaryOp, Edge, Event, Expr, ExprKind, Process, ProcessKind, Stmt, UnaryOp};
use crate::lower::slice_expr;
use crate::scope::Env;

/// LRM 29.3.4: simulators need not take more inputs.
const MAX_INPUTS: usize = 10;

/// Outcomes a table allows for some values of the inputs, as a set.
type Goal = u8;
const ZERO: Goal = 1;
const ONE: Goal = 2;
const X: Goal = 4;
const HOLD: Goal = 8;
const ANY: Goal = 15;

fn to(bit: bool) -> Goal {
    if bit {
        ONE
    } else {
        ZERO
    }
}

/// The inputs a table entry matches; x never does.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Symbol {
    Level([bool; 2]),
    Change { rise: bool, fall: bool },
}

impl Symbol {
    fn level(c: char) -> Option<[bool; 2]> {
        Some(match c.to_ascii_lowercase() {
            '0' => [true, false],
            '1' => [false, true],
            'x' => [false, false],
            '?' | 'b' => [true, true],
            _ => return None,
        })
    }

    fn change(c: char) -> Option<Symbol> {
        let (rise, fall) = match c.to_ascii_lowercase() {
            'r' | 'p' => (true, false),
            'f' | 'n' => (false, true),
            '*' => (true, true),
            _ => return None,
        };
        Some(Symbol::Change { rise, fall })
    }
}

#[derive(Debug)]
struct Row {
    inputs: Vec<Symbol>,
    state: [bool; 2],
    next: Goal,
}

impl Row {
    fn new(entry: &SyntaxNode) -> Option<Row> {
        let text: String = ast::tokens(entry)
            .map(|t| t.text().replace(char::is_whitespace, ""))
            .collect();
        let fields: Vec<&str> = text.trim_end_matches(';').split(':').collect();
        let (inputs, state, next) = match fields.as_slice() {
            [i, o] => (i, "?", o),
            [i, s, o] => (i, *s, o),
            _ => return None,
        };
        let mut symbols = Vec::new();
        let mut chars = inputs.chars();
        while let Some(c) = chars.next() {
            symbols.push(if c == '(' {
                let from = Symbol::level(chars.next()?)?;
                let to = Symbol::level(chars.next()?)?;
                if chars.next()? != ')' {
                    return None;
                }
                Symbol::Change {
                    rise: from[0] && to[1],
                    fall: from[1] && to[0],
                }
            } else {
                match Symbol::level(c) {
                    Some(l) => Symbol::Level(l),
                    None => Symbol::change(c)?,
                }
            });
        }
        let next = match next.to_ascii_lowercase().as_str() {
            "0" => ZERO,
            "1" => ONE,
            "x" => X,
            "-" => HOLD,
            _ => return None,
        };
        let mut state = state.chars();
        let level = Symbol::level(state.next()?)?;
        Some(Row {
            inputs: symbols,
            state: level,
            next,
        })
    }

    /// Whether the entry applies with the inputs at `now` after input
    /// `changed` got its value there.
    fn matches(&self, now: usize, changed: Option<usize>, state: usize) -> bool {
        self.state[state]
            && self.inputs.iter().enumerate().all(|(i, s)| match s {
                Symbol::Level(l) => l[now >> i & 1],
                Symbol::Change { rise, fall } => {
                    changed == Some(i) && if now >> i & 1 == 1 { *rise } else { *fall }
                }
            })
    }

    fn level_sensitive(&self) -> bool {
        self.inputs.iter().all(|s| matches!(s, Symbol::Level(_)))
    }
}

/// A decision over the inputs of a primitive.
#[derive(Clone, Debug, PartialEq)]
enum Tree {
    Leaf(Goal),
    /// The input, or its inverse.
    Input(usize, bool),
    /// The input, then what follows when it is 1 and when it is 0.
    Split(usize, Box<Tree>, Box<Tree>),
}

/// Entry `i` of `goals` is for the values of `vars` in the bits of `i`.
fn tree(mut vars: Vec<usize>, mut goals: Vec<Goal>) -> Tree {
    let halves = |goals: &[Goal], at: usize| -> (Vec<Goal>, Vec<Goal>) {
        let side = |bit: usize| {
            let on = |i: &usize| *i >> at & 1 == bit;
            (0..goals.len()).filter(on).map(|i| goals[i]).collect()
        };
        (side(0), side(1))
    };
    for at in (0..vars.len()).rev() {
        let (low, high) = halves(&goals, at);
        let both: Vec<Goal> = low.iter().zip(&high).map(|(a, b)| a & b).collect();
        if both.iter().all(|&g| g != 0) {
            goals = both;
            vars.remove(at);
        }
    }
    if let Some(leaf) = leaf(&goals) {
        return Tree::Leaf(leaf);
    }
    for (at, &v) in vars.iter().enumerate() {
        for inverted in [false, true] {
            if goals
                .iter()
                .enumerate()
                .all(|(i, g)| g & to((i >> at & 1 == 1) != inverted) != 0)
            {
                return Tree::Input(v, inverted);
            }
        }
    }
    let cost = |goals: &[Goal]| match leaf(goals) {
        Some(_) => 0,
        None => {
            let inputs = goals.len().trailing_zeros() as usize;
            let needed = |at: &usize| {
                let (low, high) = halves(goals, *at);
                low.iter().zip(&high).any(|(a, b)| a & b == 0)
            };
            (0..inputs).filter(needed).count()
        }
    };
    let split = (0..vars.len()).min_by_key(|&at| {
        let (low, high) = halves(&goals, at);
        cost(&low) + cost(&high)
    });
    let Some(at) = split else {
        return Tree::Leaf(X);
    };
    let (low, high) = halves(&goals, at);
    let v = vars.remove(at);
    let on = tree(vars.clone(), high);
    let off = tree(vars, low);
    Tree::Split(v, Box::new(on), Box::new(off))
}

/// The one outcome that all of `goals` allow.
fn leaf(goals: &[Goal]) -> Option<Goal> {
    let common = goals.iter().fold(ANY, |a, g| a & g);
    [HOLD, ZERO, ONE, X].into_iter().find(|g| common & g != 0)
}

impl Tree {
    fn holds(&self) -> bool {
        match self {
            Tree::Leaf(g) => *g == HOLD,
            Tree::Input(..) => false,
            Tree::Split(_, a, b) => a.holds() || b.holds(),
        }
    }

    fn expr(&self, inputs: &[Expr], span: Span) -> Expr {
        let bit = |kind| Expr {
            kind,
            width: 1,
            signed: false,
            span,
        };
        let input = |i: usize, inverted: bool| match inverted {
            true => bit(ExprKind::Unary(UnaryOp::Not, Box::new(inputs[i].clone()))),
            false => inputs[i].clone(),
        };
        let binary = |op, a: Expr, b: Expr| bit(ExprKind::Binary(op, Box::new(a), Box::new(b)));
        match self {
            Tree::Leaf(g) => {
                let value = match *g {
                    ZERO => Bit::Zero,
                    ONE => Bit::One,
                    _ => Bit::X,
                };
                bit(ExprKind::Const(LogicVec::fill(1, value)))
            }
            Tree::Input(i, inverted) => input(*i, *inverted),
            Tree::Split(i, on, off) => match (&**on, &**off) {
                (Tree::Leaf(ZERO), b) => {
                    binary(BinaryOp::And, input(*i, true), b.expr(inputs, span))
                }
                (Tree::Leaf(ONE), b) => {
                    binary(BinaryOp::Or, input(*i, false), b.expr(inputs, span))
                }
                (a, Tree::Leaf(ZERO)) => {
                    binary(BinaryOp::And, input(*i, false), a.expr(inputs, span))
                }
                (a, Tree::Leaf(ONE)) => binary(BinaryOp::Or, input(*i, true), a.expr(inputs, span)),
                (Tree::Input(a, x), Tree::Input(b, y)) if a == b && x != y => {
                    binary(BinaryOp::Xor, input(*i, false), input(*b, *y))
                }
                (a, b) => bit(ExprKind::Cond(
                    Box::new(input(*i, false)),
                    Box::new(a.expr(inputs, span)),
                    Box::new(b.expr(inputs, span)),
                )),
            },
        }
    }

    fn stmt(&self, inputs: &[Expr], assign: &dyn Fn(Expr) -> Stmt, span: Span) -> Stmt {
        match self {
            Tree::Leaf(HOLD) => Stmt::Null,
            Tree::Split(i, on, off) if self.holds() => {
                let branch = |t: &Tree| t.stmt(inputs, assign, span);
                match (branch(on), branch(off)) {
                    (Stmt::Null, b) => when(Tree::Input(*i, true).expr(inputs, span), b, None),
                    (a, Stmt::Null) => when(inputs[*i].clone(), a, None),
                    (a, b) => when(inputs[*i].clone(), a, Some(b)),
                }
            }
            t => assign(t.expr(inputs, span)),
        }
    }
}

fn when(cond: Expr, then: Stmt, other: Option<Stmt>) -> Stmt {
    Stmt::If {
        cond,
        then_branch: Box::new(then),
        else_branch: other.map(Box::new),
        qualifier: crate::ir::Qualifier::None,
    }
}

/// An input value that sets the output whatever the clock does.
#[derive(Clone, Copy, Debug)]
struct Control {
    input: usize,
    active: bool,
    value: bool,
}

#[derive(Debug)]
enum Behavior {
    Logic(Tree),
    Latch(Tree),
    FlipFlop {
        clock: usize,
        rising: bool,
        /// First match wins.
        controls: Vec<Control>,
        load: Tree,
    },
    /// No form above does what the table says.
    Other,
}

#[derive(Debug)]
pub(crate) struct Primitive {
    inputs: usize,
    behavior: Behavior,
    initial: Option<Bit>,
}

impl Primitive {
    fn new(node: &SyntaxNode) -> Primitive {
        let ports = ast::child(node, SyntaxKind::UdpPortList);
        let names = ports
            .iter()
            .flat_map(ast::tokens)
            .filter(|t| matches!(t.kind(), SyntaxKind::Ident | SyntaxKind::EscapedIdent));
        let inputs = names.count().saturating_sub(1);
        let rows: Option<Vec<Row>> = ast::child(node, SyntaxKind::UdpTable)
            .iter()
            .flat_map(|t| ast::children(t, SyntaxKind::UdpEntry))
            .map(|e| Row::new(&e).filter(|r| r.inputs.len() == inputs))
            .collect();
        let sequential = ast::child(node, SyntaxKind::UdpTable).is_some_and(|t| {
            ast::children(&t, SyntaxKind::UdpEntry)
                .any(|e| ast::tokens(&e).filter(|t| t.text() == ":").count() == 2)
        });
        let behavior = match rows {
            Some(rows) if (1..=MAX_INPUTS).contains(&inputs) && !rows.is_empty() => {
                if sequential {
                    behavior(inputs, &rows)
                } else {
                    let goal = |now| rows.iter().find(|r| r.matches(now, None, 0));
                    let goals = (0..1 << inputs).map(|now| goal(now).map_or(X, |r| r.next));
                    Behavior::Logic(tree((0..inputs).collect(), goals.collect()))
                }
            }
            _ => Behavior::Other,
        };
        Primitive {
            inputs,
            behavior,
            initial: initial(node),
        }
    }
}

/// The value of `initial q = 1'b0;`, or of `output reg q = 1'b0`.
fn initial(node: &SyntaxNode) -> Option<Bit> {
    let set = |n: &SyntaxNode| {
        let text = ast::text(n);
        let value = text.split_once('=')?.1;
        let value = value.split([',', ')', ';']).next()?.trim();
        match value.chars().last()?.to_ascii_lowercase() {
            '0' => Some(Bit::Zero),
            '1' => Some(Bit::One),
            _ => None,
        }
    };
    node.children()
        .filter(|c| {
            matches!(
                c.kind(),
                SyntaxKind::UdpInitial
                    | SyntaxKind::UdpPortList
                    | SyntaxKind::PortDecl
                    | SyntaxKind::DataDecl
            )
        })
        .find_map(|c| set(&c))
}

/// Next state of a sequential table; `None` when it gives x or no value.
fn next(levels: &[&Row], edges: &[&Row], now: usize, changed: usize, state: usize) -> Option<bool> {
    // LRM 29.6: level-sensitive entries come first.
    let row = levels
        .iter()
        .chain(edges)
        .find(|r| r.matches(now, Some(changed), state))?;
    match row.next {
        ZERO => Some(false),
        ONE => Some(true),
        HOLD => Some(state == 1),
        _ => None,
    }
}

/// What all the changes seen so far allow, by the values of the inputs.
struct Seen(Vec<Goal>);

impl Seen {
    fn add(&mut self, now: usize, state: bool, next: bool) {
        self.0[now] &= if state == next {
            HOLD | to(next)
        } else {
            to(next)
        };
    }

    fn fits(&self) -> bool {
        self.0.iter().all(|&g| g != 0)
    }
}

fn behavior(inputs: usize, rows: &[Row]) -> Behavior {
    let (levels, edges): (Vec<&Row>, Vec<&Row>) = rows.iter().partition(|r| r.level_sensitive());
    let mut changes = Vec::new();
    for now in 0..1usize << inputs {
        for changed in 0..inputs {
            for state in 0..2 {
                if let Some(to) = next(&levels, &edges, now, changed, state) {
                    changes.push((now, changed, state, to));
                }
            }
        }
    }
    // States that no change leads to put no limit on what the table does.
    let mut reached = vec![[true; 2]; 1 << inputs];
    for _ in 0..8 {
        let mut then = vec![[false; 2]; 1 << inputs];
        for &(now, changed, state, to) in &changes {
            if reached[now ^ 1 << changed][state] {
                then[now][usize::from(to)] = true;
            }
        }
        if then == reached {
            break;
        }
        reached = then;
    }
    changes.retain(|&(now, changed, state, _)| reached[now ^ 1 << changed][state]);
    if changes.is_empty() {
        return Behavior::Other;
    }

    let mut all = Seen(vec![ANY & !X; 1 << inputs]);
    for &(now, _, state, to) in &changes {
        all.add(now, state == 1, to);
    }
    if all.fits() {
        let t = tree((0..inputs).collect(), all.0);
        return match t.holds() {
            true => Behavior::Latch(t),
            false => Behavior::Logic(t),
        };
    }
    for clock in 0..inputs {
        for rising in [true, false] {
            if let Some(b) = flip_flop(inputs, &changes, clock, rising) {
                return b;
            }
        }
    }
    Behavior::Other
}

fn flip_flop(
    inputs: usize,
    changes: &[(usize, usize, usize, bool)],
    clock: usize,
    rising: bool,
) -> Option<Behavior> {
    let up = |now: usize, input: usize| now >> input & 1 == 1;
    let mut load = Seen(vec![ANY & !X; 1 << inputs]);
    let mut rest = Seen(vec![ANY & !X; 1 << inputs]);
    for &(now, changed, state, to) in changes {
        let seen = match changed == clock && up(now, clock) == rising {
            true => &mut load,
            false => &mut rest,
        };
        seen.add(now, state == 1, to);
    }
    if !load.fits() || !rest.fits() {
        return None;
    }
    let mut left: Vec<usize> = (0..1 << inputs).collect();
    let mut controls: Vec<Control> = Vec::new();
    while !left.iter().all(|&now| rest.0[now] & HOLD != 0) {
        let sets = |c: &Control| {
            let mut on = left.iter().filter(|&&now| up(now, c.input) == c.active);
            let mut forced = false;
            on.all(|&now| {
                forced |= rest.0[now] & HOLD == 0;
                rest.0[now] & to(c.value) != 0
            }) && forced
        };
        let control = (0..inputs)
            .filter(|&input| input != clock)
            .flat_map(|input| [(input, true), (input, false)])
            .flat_map(|(input, active)| {
                [false, true].map(|value| Control {
                    input,
                    active,
                    value,
                })
            })
            .find(sets)?;
        left.retain(|&now| up(now, control.input) != control.active);
        controls.push(control);
    }
    // The clock and the controls have known values when the output loads.
    let mut goals = vec![ANY; 1 << inputs];
    for now in left {
        if up(now, clock) == rising {
            goals[now] = load.0[now];
        }
    }
    let load = tree((0..inputs).collect(), goals);
    (load != Tree::Leaf(HOLD)).then_some(Behavior::FlipFlop {
        clock,
        rising,
        controls,
        load,
    })
}

impl Elab<'_> {
    fn primitive(&mut self, node: &SyntaxNode) -> Rc<Primitive> {
        if let Some(p) = self.primitives.get(node) {
            return p.clone();
        }
        let p = Rc::new(Primitive::new(node));
        self.primitives.insert(node.clone(), p.clone());
        p
    }

    /// The processes of one instance, or array of instances, of a primitive.
    pub(crate) fn lower_primitive(
        &mut self,
        env: &Env,
        hier: &SyntaxNode,
        dflt: Span,
        scope: &str,
    ) -> Vec<Process> {
        let def = hier
            .parent()
            .and_then(|p| ast::child(&p, SyntaxKind::TypeName))
            .and_then(|t| ast::path_segments(&t).pop())
            .and_then(|n| self.lib.find(&n).cloned());
        let (Some(def), Some(list)) = (def, ast::child(hier, SyntaxKind::ArgList)) else {
            return Vec::new();
        };
        if def.kind != DefKind::Primitive {
            return Vec::new();
        }
        let p = self.primitive(&def.node);
        let count = match self.array_indices(env, hier) {
            Some(indices) => indices.len() as u32,
            None => 1,
        };
        let terminals: Vec<Option<SyntaxNode>> = list
            .children()
            .map(|a| ast::exprs(&a).into_iter().next())
            .collect();
        let Some(Some(output)) = terminals.first() else {
            return Vec::new();
        };
        let targets = Expr {
            width: 0,
            signed: false,
            span: dflt,
            kind: ExprKind::Concat(self.lower_lhs(env, output, dflt)),
        };
        let targets = Expr {
            width: match &targets.kind {
                ExprKind::Concat(v) => v.iter().fold(0, |w, e| w.saturating_add(e.width)),
                _ => 0,
            },
            ..targets
        };
        let mut inputs: Vec<Expr> = Vec::new();
        for at in 1..=p.inputs {
            inputs.push(match terminals.get(at) {
                Some(Some(e)) => self.lower_expr(env, e, dflt),
                _ => Expr {
                    kind: ExprKind::Const(LogicVec::fill(1, Bit::Z)),
                    width: 1,
                    signed: false,
                    span: dflt,
                },
            });
        }
        if matches!(p.behavior, Behavior::Other) {
            self.diag(
                Code::Unfollowed,
                Some(dflt),
                format!(
                    "the table of primitive '{}' is not followed, its output has an unknown value",
                    def.name
                ),
            );
        }
        let mut out = Vec::new();
        for k in 0..count {
            // LRM 23.3.3.5: the last instance takes the rightmost bits.
            let bit = |e: &Expr| match e.width {
                1 => e.clone(),
                w if w == count => slice_expr(e, count - 1 - k, 1),
                _ => slice_expr(e, 0, 1),
            };
            let inputs: Vec<Expr> = inputs.iter().map(bit).collect();
            out.extend(p.processes(&inputs, bit(&targets), dflt, scope));
        }
        out
    }
}

impl Primitive {
    fn processes(&self, inputs: &[Expr], target: Expr, span: Span, scope: &str) -> Vec<Process> {
        let lhs = match target.kind {
            ExprKind::Concat(parts) => parts,
            _ => vec![target],
        };
        let assign = |blocking: bool, rhs: Expr| Stmt::Assign {
            lhs: lhs.clone(),
            rhs,
            blocking,
            span,
        };
        let process = |kind, events, body| Process {
            kind,
            events,
            body,
            scope: scope.to_string(),
            span,
        };
        let mut out = Vec::new();
        if let Some(v) = self.initial {
            let value = Expr {
                kind: ExprKind::Const(LogicVec::fill(1, v)),
                width: 1,
                signed: false,
                span,
            };
            out.push(process(
                ProcessKind::Initial,
                Vec::new(),
                assign(true, value),
            ));
        }
        out.push(match &self.behavior {
            Behavior::Logic(t) => process(
                ProcessKind::Continuous,
                Vec::new(),
                assign(true, t.expr(inputs, span)),
            ),
            Behavior::Latch(t) => process(
                ProcessKind::AlwaysLatch,
                Vec::new(),
                t.stmt(inputs, &|rhs| assign(true, rhs), span),
            ),
            Behavior::FlipFlop {
                clock,
                rising,
                controls,
                load,
            } => {
                let event = |input: usize, up: bool| Event {
                    edge: if up { Edge::Pos } else { Edge::Neg },
                    expr: inputs[input].clone(),
                };
                let mut events = vec![event(*clock, *rising)];
                events.extend(controls.iter().map(|c| event(c.input, c.active)));
                let mut body = load.stmt(inputs, &|rhs| assign(false, rhs), span);
                for c in controls.iter().rev() {
                    let cond = Tree::Input(c.input, !c.active).expr(inputs, span);
                    let value = Tree::Leaf(to(c.value)).expr(inputs, span);
                    let other = Some(body).filter(|b| *b != Stmt::Null);
                    body = when(cond, assign(false, value), other);
                }
                process(ProcessKind::Always, events, body)
            }
            Behavior::Other => process(
                ProcessKind::Continuous,
                Vec::new(),
                assign(
                    true,
                    Expr {
                        kind: ExprKind::Opaque(inputs.to_vec()),
                        width: 1,
                        signed: false,
                        span,
                    },
                ),
            ),
        });
        out
    }
}
