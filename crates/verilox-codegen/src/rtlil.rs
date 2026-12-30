// SPDX-License-Identifier: Apache-2.0
//! The elaborated design as RTLIL, the text form of Yosys's netlist, for
//! `read_rtlil`. Operators become cells at their context width (LRM 11.6),
//! procedures become RTLIL processes for Yosys's `proc` passes.

mod fold;
mod iface;
mod memory;
mod outside;
mod shared;
mod tristate;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::rc::Rc;
use std::sync::Arc;

use verilox_const::{Bit, LogicVec};
use verilox_diag::{Code, Diagnostic};
use verilox_elab::internal::{
    cell_arrays, connected, covers_all, declared_full, definition_span, interfaces_behind, joined,
    path_below, quoted, wired, Joined, Range,
};
use verilox_elab::ir::{
    BinaryOp, CaseKind, Connection, Edge, Event, Expr, ExprKind, Function, Process, ProcessKind,
    Stmt, UnaryOp,
};
use verilox_elab::{
    Attribute, Design, Direction, Instance, InstanceId, InstanceKind, ParamValue, SignalId, Value,
};
use verilox_span::internal::on_large_stack;
use verilox_span::{SourceDb, Span};

use crate::elab_emit::{distinct, is_set, specializations, Spec};
use iface::{own_interfaces, Ifaces};
use memory::Memory;
pub(crate) use outside::same_modules;
use shared::{can_start, driven_outside, drives, drives_itself, started, starters, Bits};
use tristate::{contents, subtree, Releases};

/// Deepest a recursive function or task is expanded (LRM 13.4.2).
const MAX_RECURSION: usize = 64;

/// Most calls expanded in one module.
const MAX_CALLS: usize = 1 << 16;

/// Most statements of functions and tasks expanded in one module.
const MAX_CALLED: usize = 1 << 21;

/// Most bits the branches of one write at a run-time position may copy.
const MAX_WRITE_BITS: u64 = 1 << 26;

/// RTLIL text and the constructs it could not represent.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Rtlil {
    /// One module per specialization, instances as cells.
    pub text: String,
    /// `E-RTLIL-UNSUPPORTED` for each construct written as x.
    pub diagnostics: Vec<Diagnostic>,
}

/// Writes the elaborated design as RTLIL.
pub fn emit_rtlil(design: &Design) -> Rtlil {
    on_large_stack(|| emit(design, None))
}

/// [`emit_rtlil`] with an attribute `src` on every module, signal, cell and
/// process, which Yosys shows in its messages: the place in `sources`, which
/// `design` was compiled from.
pub fn emit_rtlil_with_sources(design: &Design, sources: &SourceDb) -> Rtlil {
    on_large_stack(|| emit(design, Some(sources)))
}

fn emit(design: &Design, sources: Option<&SourceDb>) -> Rtlil {
    let (mut specs, names) = specializations(design, true);
    let mut reps: Vec<InstanceId> = specs.iter().map(|s| s.inst).collect();
    let mut hier = Hier::collect(design, &reps, &names);
    if hier.represent(design, &names, &mut specs) {
        reps = specs.iter().map(|s| s.inst).collect();
        hier = Hier {
            mixed: hier.mixed,
            ..Hier::collect(design, &reps, &names)
        };
    }
    hier.starters = starters(design);
    let ifaces = Ifaces::collect(design, &names, &reps);
    let mut text = String::from("autoidx 1\n");
    let mut diagnostics = Vec::new();
    for spec in specs {
        if design[spec.inst].kind == InstanceKind::Interface {
            continue;
        }
        let mut m = Module::new(design, spec.inst, &names, &hier, &ifaces, sources);
        m.build();
        let top = design.tops.contains(&spec.inst);
        if top {
            text.push_str("attribute \\top 1\n");
        }
        let inst = &design[spec.inst];
        let marks = inst.module_attributes.iter();
        let marks = marks.filter(|a| !(top && a.name == "top"));
        text.push_str(&attributes("", marks, sources, definition_span(inst)));
        m.write(&spec.name, &mut text);
        diagnostics.append(&mut m.diags);
    }
    Rtlil {
        text,
        diagnostics: distinct(diagnostics),
    }
}

/// Reads of signals in descendant instances, which RTLIL cannot reference
/// directly: the signal becomes an output port of its module, each module
/// on the way up passes it on through a port named by its relative path,
/// and the reader gets a wire connected to its child's port.
#[derive(Default)]
struct Hier {
    /// Ports to add, by specialization name.
    ports: HashMap<String, Vec<HierPort>>,
    /// For a reading instance: per signal, the wire name and the child and
    /// child port that drive it.
    reads: HashMap<InstanceId, HashMap<SignalId, HierRead>>,
    /// Signals read up or across the hierarchy: input ports, by
    /// specialization, on the way down from the closest common ancestor.
    ups: HashMap<String, Vec<UpPort>>,
    /// For a reading instance: input ports of instances below it, and the
    /// signals they are connected to.
    sources: HashMap<(InstanceId, SignalId), SignalId>,
    /// For a reading instance: input ports of its children connected to an
    /// expression of its own, with their width.
    connected: HashMap<(InstanceId, SignalId), (Expr, u32)>,
    /// The signals each instance gets through the ports in `ups`.
    given: HashMap<InstanceId, BTreeSet<SignalId>>,
    /// Modules in whose instances one name means different signals.
    mixed: HashSet<String>,
    /// For an instance those above it that start signals of it.
    starters: HashMap<InstanceId, BTreeSet<InstanceId>>,
    /// The first values that an instance gives signals of others.
    starts: RefCell<HashMap<InstanceId, Rc<Vec<Start>>>>,
}

/// What an input port of an instance below a reader takes its value from.
enum Source {
    Signal(SignalId),
    /// An expression of the reader, connected to a port of this many bits.
    Expr(Expr, u32),
}

/// The source of an input port of an instance below `reader`, through ports
/// connected to whole signals.
fn input_source(design: &Design, reader: InstanceId, sig: SignalId) -> Option<Source> {
    let mut cur = sig;
    while cur.instance() != reader {
        let inst = &design[cur.instance()];
        let s = inst.signals.get(cur.index())?;
        let input = inst
            .ports
            .iter()
            .any(|p| p.name == s.name && p.direction == Direction::In);
        if !input {
            break;
        }
        let conn = inst.connections.iter().find(|c| *c.port == *s.name)?;
        let e = conn.expr.as_ref()?;
        let whole = match e.kind {
            ExprKind::Signal { signal, lsb: 0, .. } => {
                let from = design[signal.instance()].signals.get(signal.index())?;
                let same = total_width(from) == e.width && total_width(s) == e.width;
                same.then_some(signal)
            }
            _ => None,
        };
        let Some(signal) = whole else {
            let direct = inst.parent == Some(reader);
            return direct.then(|| Source::Expr(e.clone(), total_width(s)));
        };
        cur = signal;
    }
    (cur != sig).then_some(Source::Signal(cur))
}

/// A signal of an instance above or beside, as an input port named by its
/// path, such as `\top.k`.
#[derive(Clone)]
struct UpPort {
    name: String,
    width: u32,
    signal: SignalId,
    /// The bits written below.
    driven: Bits,
}

struct HierPort {
    name: String,
    width: u32,
    /// `None` for the signal's own module, else the child instance and its
    /// port that drive this one.
    from: Option<(String, String)>,
    signal: usize,
    /// The bits that no reader writes.
    driven: Bits,
    /// Whether readers write a net that its own module drives too.
    both: bool,
}

#[derive(Clone)]
struct HierRead {
    wire: String,
    width: u32,
    child: String,
    port: String,
}

/// The input beside output port `port` for the bits of a signal that the
/// module does not drive.
fn input_of(port: &str) -> String {
    format!("{port}.in")
}

/// A bit of a signal and its first value.
type Start = (SignalId, u32, B);

impl Hier {
    fn collect(design: &Design, reps: &[InstanceId], names: &HashMap<InstanceId, String>) -> Hier {
        let mut hier = Hier::default();
        for &reader in reps {
            let refs = named_outside(design, reader);
            let written = match refs.is_empty() {
                true => BTreeMap::new(),
                false => driven_outside(design, reader),
            };
            for sig in refs {
                let read = match input_source(design, reader, sig) {
                    Some(Source::Signal(src)) => {
                        hier.sources.insert((reader, sig), src);
                        src
                    }
                    Some(Source::Expr(e, width)) => {
                        hier.connected.insert((reader, sig), (e, width));
                        continue;
                    }
                    None => sig,
                };
                if read.instance() != reader {
                    hier.add_read(design, names, reader, read, written.get(&read));
                }
            }
        }
        // Signal order depends on whether the design is expanded.
        for ports in hier.ports.values_mut() {
            ports.sort_by(|a, b| a.name.cmp(&b.name));
        }
        hier.collect_ups(design, reps, names);
        hier
    }

    /// Ports that carry `sig` up from its instance to `reader`, above it.
    fn add_read(
        &mut self,
        design: &Design,
        names: &HashMap<InstanceId, String>,
        reader: InstanceId,
        sig: SignalId,
        written: Option<&Bits>,
    ) {
        let both = written.is_some() && released_twice(design, reader, sig);
        let hier = self;
        {
            {
                let mut chain = Vec::new();
                let mut cur = sig.instance();
                while cur != reader {
                    chain.push(cur);
                    match design[cur].parent {
                        Some(p) => cur = p,
                        None => break,
                    }
                }
                if cur != reader || chain.is_empty() {
                    return;
                }
                chain.reverse();
                let leaf = &design[sig.instance()];
                let Some(s) = leaf.signals.get(sig.index()) else {
                    return;
                };
                let width = total_width(s);
                // An input port cannot also be an output: its value leaves
                // its module through a wire of its own. A design that is not
                // expanded holds no connections of the instances on the way.
                let input = design.expanded
                    && leaf
                        .ports
                        .iter()
                        .any(|p| p.name == s.name && p.direction == Direction::In);
                let own = if input {
                    format!("{}.in", s.name)
                } else {
                    s.name.clone()
                };
                // The port of chain[k] that carries the signal: its path below
                // chain[k], ending in the signal name.
                let port_of = |k: usize| -> String {
                    let mut parts: Vec<&str> = chain[k + 1..]
                        .iter()
                        .map(|&i| relative_path(design, i))
                        .collect();
                    parts.push(&own);
                    parts.join(".")
                };
                for (k, &id) in chain.iter().enumerate() {
                    let Some(spec) = names.get(&id) else { continue };
                    let from = chain
                        .get(k + 1)
                        .map(|&c| (relative_path(design, c).to_string(), port_of(k + 1)));
                    let ports = hier.ports.entry(spec.clone()).or_default();
                    let name = port_of(k);
                    let at = ports.iter().position(|p| p.name == name);
                    let at = at.unwrap_or_else(|| {
                        ports.push(HierPort {
                            name,
                            width,
                            from,
                            signal: sig.index(),
                            driven: vec![true; width as usize],
                            both: false,
                        });
                        ports.len() - 1
                    });
                    if let Some(written) = written.filter(|_| !input) {
                        for (d, &w) in ports[at].driven.iter_mut().zip(written) {
                            *d &= !w;
                        }
                        ports[at].both |= both;
                    }
                }
                let child = relative_path(design, chain[0]);
                let wire = format!("{child}.{}", port_of(0));
                hier.reads.entry(reader).or_default().insert(
                    sig,
                    HierRead {
                        wire,
                        width,
                        child: child.to_string(),
                        port: port_of(0),
                    },
                );
            }
        }
    }

    /// Takes an instance for each module that gets every signal in `ups` from
    /// outside: in others `top.a.x` can be a signal of their own, which their
    /// text does not tell from it. Gives whether one changed.
    fn represent(
        &mut self,
        design: &Design,
        names: &HashMap<InstanceId, String>,
        specs: &mut [Spec],
    ) -> bool {
        let mut instances: HashMap<&str, Vec<InstanceId>> = HashMap::new();
        for (id, _) in design.instances().filter(|_| !self.ups.is_empty()) {
            if let Some(name) = names.get(&id).filter(|n| self.ups.contains_key(*n)) {
                instances.entry(name).or_default().push(id);
            }
        }
        let mut changed = false;
        for spec in specs {
            let (Some(ups), Some(all)) =
                (self.ups.get(&spec.name), instances.get(spec.name.as_str()))
            else {
                continue;
            };
            let gets = |id: InstanceId, up: &UpPort| {
                let given = self.given.get(&id);
                given.is_some_and(|g| g.contains(&up.signal))
            };
            let inside = |id: InstanceId, up: &UpPort| {
                let mut above =
                    std::iter::successors(Some(up.signal.instance()), |&i| design[i].parent);
                above.any(|i| i == id)
            };
            let whole = |id: &InstanceId| ups.iter().all(|up| gets(*id, up));
            let same = |id: &InstanceId| ups.iter().all(|up| gets(*id, up) || inside(*id, up));
            let own = Some(spec.inst).filter(whole);
            match own.or_else(|| all.iter().copied().find(whole)) {
                Some(id) if all.iter().all(same) => {
                    changed |= id != spec.inst;
                    spec.inst = id;
                }
                _ => {
                    self.mixed.insert(spec.name.clone());
                }
            }
        }
        changed
    }

    /// Reads of signals that are neither in the reader nor below it: the
    /// closest common ancestor reads the signal, and each module on the way
    /// down to the reader gets it as an input port.
    fn collect_ups(
        &mut self,
        design: &Design,
        reps: &[InstanceId],
        names: &HashMap<InstanceId, String>,
    ) {
        let reps: HashSet<InstanceId> = reps.iter().copied().collect();
        for (reader, inst) in design.instances() {
            if inst.kind == InstanceKind::Interface {
                continue;
            }
            let refs = named_outside(design, reader);
            if refs.is_empty() {
                continue;
            }
            let written = driven_outside(design, reader);
            let above: Vec<InstanceId> =
                std::iter::successors(Some(reader), |&i| design[i].parent).collect();
            for sig in refs {
                let Some(common) =
                    outside::above(design, sig.instance()).find(|i| above.contains(i))
                else {
                    continue;
                };
                // An ancestor that is written as another instance has the same
                // reads below it as that one.
                if common == reader || !reps.contains(&common) {
                    continue;
                }
                let Some(s) = design[sig.instance()].signals.get(sig.index()) else {
                    continue;
                };
                let written = written.get(&sig);
                if sig.instance() != common {
                    self.add_read(design, names, common, sig, written);
                }
                let none = vec![false; total_width(s) as usize];
                let written = written.unwrap_or(&none);
                let name = format!("{}.{}", design[sig.instance()].path, s.name);
                for &i in above.iter().take_while(|&&i| i != common) {
                    let Some(spec) = names.get(&i) else { continue };
                    self.given.entry(i).or_default().insert(sig);
                    let ports = self.ups.entry(spec.clone()).or_default();
                    match ports.iter_mut().find(|p| p.name == name) {
                        Some(p) => shared::add(&mut p.driven, written),
                        None => ports.push(UpPort {
                            name: name.clone(),
                            width: total_width(s),
                            signal: sig,
                            driven: written.clone(),
                        }),
                    }
                }
            }
        }
    }
}

/// Whether the module of a net that `writer` drives, or one below it, drives
/// it too, with z in one of them.
fn released_twice(design: &Design, writer: InstanceId, net: SignalId) -> bool {
    let at = contents(design, net.instance());
    let own = SignalId::new(at, net.index());
    let mut releases = Releases::default();
    let name = design[at].signals.get(net.index()).map(|s| &s.name);
    name.is_some_and(|name| drives(design, at, name))
        && (releases.can_be_z(design, subtree(design, at), own)
            || releases.can_be_z(design, subtree(design, writer), net))
}

/// The signals of other instances, without those of interfaces, that the
/// module of `id` names.
fn named_outside(design: &Design, id: InstanceId) -> BTreeSet<SignalId> {
    let inst = &design[id];
    let mut found = BTreeSet::new();
    let mut note = |e: &Expr| {
        let (ExprKind::Signal { signal, .. } | ExprKind::Dynamic { signal, .. }) = e.kind else {
            return;
        };
        let at = signal.instance();
        if at != id && design[at].kind != InstanceKind::Interface {
            found.insert(signal);
        }
    };
    for p in &inst.processes {
        let started = started(design, id, p);
        if !can_start(design, id, &started) && !started.is_empty() {
            continue;
        }
        let mut note = |e: &Expr| match e.kind {
            ExprKind::Signal { signal, .. } if started.contains(&signal) => {}
            ExprKind::Dynamic { signal, .. } if started.contains(&signal) => {}
            _ => note(e),
        };
        p.events.iter().for_each(|ev| ev.expr.visit(&mut note));
        stmt_exprs(&p.body, &mut note);
    }
    for f in &inst.functions {
        stmt_exprs(&f.body, &mut note);
    }
    for &c in &inst.children {
        let connected = design[c].connections.iter().filter_map(|c| c.expr.as_ref());
        connected.for_each(|e| e.visit(&mut note));
    }
    found
}

/// Path of an instance within the module that contains it, with the generate
/// blocks on the way: `g[0].u`.
fn relative_path(design: &Design, id: InstanceId) -> &str {
    let inst = &design[id];
    inst.parent
        .map(|p| path_below(design, id, p))
        .filter(|p| !p.is_empty())
        .unwrap_or(&inst.name)
}

fn stmt_exprs(s: &Stmt, f: &mut impl FnMut(&Expr)) {
    match s {
        Stmt::Assign { lhs, rhs, .. } => {
            for e in lhs {
                e.visit(f);
            }
            rhs.visit(f);
        }
        Stmt::If {
            cond,
            then_branch,
            else_branch,
            ..
        } => {
            cond.visit(f);
            stmt_exprs(then_branch, f);
            if let Some(e) = else_branch {
                stmt_exprs(e, f);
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
                for l in &i.labels {
                    l.visit(f);
                }
                stmt_exprs(&i.body, f);
            }
            if let Some(d) = default {
                stmt_exprs(d, f);
            }
        }
        Stmt::Block(v) => {
            for s in v {
                stmt_exprs(s, f);
            }
        }
        Stmt::Loop { body, .. } => stmt_exprs(body, f),
        Stmt::Call(_, args) => {
            for a in args {
                a.visit(f);
            }
        }
        Stmt::Return(Some(e)) => e.visit(f),
        _ => {}
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum B {
    W(u32, u32),
    C(u8),
}

const ZERO: B = B::C(b'0');
const ONE: B = B::C(b'1');
const X: B = B::C(b'x');

type Sig = Vec<B>;

fn konst(v: &LogicVec) -> Sig {
    (0..v.width())
        .map(|i| match v.get(i) {
            Bit::Zero => ZERO,
            Bit::One => ONE,
            Bit::X => X,
            Bit::Z => B::C(b'z'),
        })
        .collect()
}

/// `$isunknown` is 0 in synthesis, where no bit is x or z.
fn is_bit_function(name: &str) -> bool {
    matches!(
        name,
        "$countones" | "$onehot" | "$onehot0" | "$clog2" | "$isunknown"
    )
}

fn int_sig(value: i64, width: u32) -> Sig {
    (0..width)
        .map(|i| {
            if (value >> i.min(63)) & 1 == 1 {
                ONE
            } else {
                ZERO
            }
        })
        .collect()
}

fn fit(mut s: Sig, width: u32, signed: bool) -> Sig {
    let width = width as usize;
    if s.len() > width {
        s.truncate(width);
    } else {
        let fill = match (signed, s.last()) {
            (true, Some(&b)) => b,
            _ => ZERO,
        };
        s.resize(width, fill);
    }
    s
}

/// `s` without the zeros a cell adds back by itself. Yosys finds a reset in
/// `rst == 0` only when the signal is the whole operand.
fn trim(mut s: Sig) -> Sig {
    while s.len() > 1 && s.last() == Some(&ZERO) {
        s.pop();
    }
    s
}

fn ident(name: &str) -> String {
    let name = name.strip_prefix('\\').unwrap_or(name);
    let clean: String = name
        .chars()
        .map(|c| if c.is_whitespace() { '_' } else { c })
        .collect();
    format!("\\{clean}")
}

/// `attribute` lines for something at `span`, which gets no `src` of its own
/// when it has one.
fn attributes<'a>(
    pad: &str,
    list: impl IntoIterator<Item = &'a Attribute>,
    mut sources: Option<&SourceDb>,
    span: Span,
) -> String {
    let mut out = String::new();
    for a in list {
        let value = match &a.value {
            v if is_set(v) => "1".to_string(),
            Value::Logic(v) if v.width() == 32 && v.is_known() => {
                let bits = v.clone().with_signed(true);
                bits.to_decimal_string()
            }
            Value::Logic(v) => format!("{}'{}", v.width(), v.to_binary_string()),
            Value::Str(v) => quoted(v),
            Value::Real(r) => format!("\"{r:?}\""),
            _ => continue,
        };
        sources = sources.filter(|_| a.name != "src");
        let _ = writeln!(out, "{pad}attribute {} {value}", ident(&a.name));
    }
    if let Some(db) = sources {
        let at = db.location(span);
        let place = format!("{}:{}.{}", at.name, at.pos.line, at.pos.col);
        let place = quoted(&place);
        let _ = writeln!(out, "{pad}attribute \\src {place}");
    }
    out
}

struct Wire {
    /// `attribute` lines.
    attributes: String,
    name: String,
    width: u32,
    signed: bool,
    port: Option<(&'static str, usize)>,
    /// Whether the module is written without it.
    hidden: bool,
}

#[derive(Default)]
struct Case {
    compare: Vec<Sig>,
    actions: Vec<(Sig, Sig)>,
    switches: Vec<Switch>,
}

struct Switch {
    attrs: &'static [&'static str],
    sel: Sig,
    cases: Vec<Case>,
}

/// What a branch does: a statement, the rest of a chain of `if` of which one
/// condition holds, a raw slice write, or, for values that no branch is for
/// and that do not occur, leave every bit the other branches write undefined.
enum Body<'s> {
    Stmt(&'s Stmt),
    All(Vec<&'s Stmt>),
    Chain(&'s Stmt),
    Write(Place, Sig, bool),
    Undefined,
}

#[derive(Clone, Copy)]
struct Place {
    wire: u32,
    lsb: u32,
    width: u32,
}

/// A write at a position known only at run time: what each value of the
/// indexes, one after the other in `select`, writes.
struct Dyn {
    wire: u32,
    select: Sig,
    parts: Vec<Part>,
    width: u32,
}

/// Bits `from..from + place.width` of the value go to `place`.
struct Part {
    label: Sig,
    place: Place,
    from: u32,
}

/// A write of `width` bits into `wire` at the run-time bit position that
/// `-amount` gives, for a wire too wide to list each position.
struct Shifted {
    wire: u32,
    amount: Sig,
    width: u32,
}

/// A write to `width` bits of a memory word, at what `steps` select.
struct Word {
    memory: Memory,
    address: Sig,
    steps: Vec<WordStep>,
    width: u32,
}

/// A select of `width` bits: from bit `lsb`, or at a run-time `offset`.
struct WordStep {
    lsb: u32,
    offset: Option<Shift>,
    width: u32,
}

enum Shift {
    Up(Sig),
    /// Up by the negated amount, down where that is negative.
    Either(Sig),
}

enum Target {
    Bits(Place),
    Dynamic(Dyn),
    Shifted(Shifted),
    Word(Word),
    None(u32),
}

/// A target behind selects: what `steps`, outermost first, select in `root`.
struct Reach<'e> {
    root: &'e Expr,
    steps: Vec<Step<'e>>,
}

/// A select of `width` bits from `bias`, plus `stride * index`.
struct Step<'e> {
    index: Option<(&'e Expr, i64)>,
    bias: i64,
    width: u32,
}

fn reach(e: &Expr) -> Reach<'_> {
    let (base, step) = match &e.kind {
        ExprKind::Slice { base, lsb, .. } => (base, (None, i64::from(*lsb))),
        ExprKind::Select {
            base,
            index,
            stride,
            bias,
            ..
        } => (base, (Some((&**index, *stride)), *bias)),
        _ => {
            return Reach {
                root: e,
                steps: Vec::new(),
            }
        }
    };
    let mut r = reach(base);
    r.steps.push(Step {
        index: step.0,
        bias: step.1,
        width: e.width,
    });
    r
}

/// Bits of a wire that a target can write: those in `bounds` of the ones
/// from `at`.
#[derive(Clone)]
struct Window {
    label: Sig,
    at: i64,
    bounds: (i64, i64),
}

/// What each value of the indexes in `steps` selects in `start`; `None` for
/// more than `limit` values.
fn windows(start: Window, steps: &[Step], limit: usize) -> Option<Vec<Window>> {
    let mut found = vec![start];
    for step in steps {
        let mut next = Vec::new();
        for w in found {
            let base = w.at + step.bias;
            let (lo, hi) = w.bounds;
            let size = i64::from(step.width);
            let select = |label: Sig, at: i64| {
                let bounds = (lo.max(at), hi.min(at + size));
                (bounds.0 < bounds.1).then_some(Window { label, at, bounds })
            };
            let Some((index, stride)) = step.index else {
                next.extend(select(w.label, base));
                continue;
            };
            let stride = if stride == 0 { 1 } else { stride };
            // The indexes whose bits end after `lo` and start before `hi`.
            let (a, b) = (lo - size + 1 - base, hi - 1 - base);
            let unit = stride.abs();
            let (from, to) = if stride > 0 {
                (-(-a).div_euclid(unit), b.div_euclid(unit))
            } else {
                (-b.div_euclid(unit), (-a).div_euclid(unit))
            };
            for k in Range::of(index).within(from, to) {
                let mut label = w.label.clone();
                label.extend(int_sig(k, index.width));
                next.extend(select(label, base + stride * k));
                if next.len() > limit {
                    return None;
                }
            }
        }
        found = next;
    }
    Some(found)
}

/// Calls that are equal have the same result.
#[derive(PartialEq, Eq, Hash)]
struct FunctionCall {
    name: String,
    args: Vec<Sig>,
    /// Values the process has given wires that the function reads by name.
    seen: Vec<(u32, Rc<Sig>)>,
}

/// `sel ? then : els` with an arm that is all z: a `$tribuf` where it drives
/// a net, a `$mux` elsewhere.
struct ZMux {
    span: Span,
    y: Sig,
    sel: Sig,
    then: Sig,
    els: Sig,
    driver: bool,
}

const Z: B = B::C(b'z');

/// A `wor` (or) or `wand` net and its drivers, each a target and a value.
type Wired = (bool, Vec<(Sig, Sig)>);

/// A `memwr` of the current process.
struct MemoryWrite {
    memory: String,
    address: Sig,
    data: Sig,
    enable: Sig,
}

enum Sync {
    Always,
    Init,
    Edges(Vec<(&'static str, Sig)>),
}

/// One bit of a signal, and whether 0 is the value that counts.
type Level = (SignalId, u32, bool);

/// A reset that several edges start: their levels, and its value.
struct Reset {
    levels: Vec<Level>,
    on: Sig,
}

/// The levels `e` is an `or` of, inverted with `low`; false for any other
/// expression.
fn levels(e: &Expr, low: bool, out: &mut Vec<Level>) -> bool {
    use BinaryOp as Bo;
    if e.width != 1 {
        return false;
    }
    match &e.kind {
        ExprKind::Signal { signal, lsb, .. } => {
            out.push((*signal, *lsb, low));
            true
        }
        ExprKind::Unary(UnaryOp::Not | UnaryOp::LogNot, a) => levels(a, !low, out),
        ExprKind::Binary(Bo::Or | Bo::LogOr, a, b) if !low => {
            levels(a, low, out) && levels(b, low, out)
        }
        ExprKind::Binary(Bo::And | Bo::LogAnd, a, b) if low => {
            levels(a, low, out) && levels(b, low, out)
        }
        ExprKind::Binary(op @ (Bo::Eq | Bo::Ne | Bo::CaseEq | Bo::CaseNe), a, b) => {
            let (value, a) = match (&a.kind, &b.kind) {
                (_, ExprKind::Const(v)) => (v.to_u64(), a),
                (ExprKind::Const(v), _) => (v.to_u64(), b),
                _ => return false,
            };
            let equal = matches!(op, Bo::Eq | Bo::CaseEq);
            match value {
                Some(k @ (0 | 1)) => levels(a, low ^ (equal == (k == 0)), out),
                _ => false,
            }
        }
        _ => false,
    }
}

/// The level that an edge leads to.
fn edge_level(ev: &Event) -> Option<Level> {
    let mut found = Vec::new();
    levels(&ev.expr, ev.edge == Edge::Neg, &mut found);
    found.first().copied().filter(|_| found.len() == 1)
}

/// The levels of a condition that is on with any of several.
fn reset_levels(cond: &Expr) -> Option<Vec<Level>> {
    let mut found = Vec::new();
    let known = levels(cond, false, &mut found);
    found.sort_unstable();
    found.dedup();
    (known && found.len() > 1).then_some(found)
}

/// The branches of a body of several `if`s that all test the same reset, as
/// one `if`: Yosys looks for a reset in the first `if` only.
fn one_reset<'e>(s: &'e Stmt, edges: &[Event]) -> Option<(&'e Expr, Vec<&'e Stmt>, Vec<&'e Stmt>)> {
    let Stmt::Block(all) = s else {
        return None;
    };
    if let [only] = all.as_slice() {
        return one_reset(only, edges);
    }
    let mut reset = None;
    let (mut on, mut off) = (Vec::new(), Vec::new());
    for s in all {
        let Stmt::If {
            cond,
            then_branch,
            else_branch,
            ..
        } = s
        else {
            return None;
        };
        let mut found = Vec::new();
        let edge = |l: &Level| edges.iter().any(|e| edge_level(e) == Some(*l));
        if !levels(cond, false, &mut found) || !found.iter().all(edge) {
            return None;
        }
        found.sort_unstable();
        if reset.get_or_insert((cond, found.clone())).1 != found {
            return None;
        }
        on.push(&**then_branch);
        off.extend(else_branch.as_deref());
    }
    Some((reset?.0, on, off))
}

/// Calls `f` on the conditions that a reset of the process can be in.
fn first_conditions<'e>(s: &'e Stmt, f: &mut impl FnMut(&'e Expr)) {
    match s {
        Stmt::Block(v) => v.iter().for_each(|s| first_conditions(s, f)),
        Stmt::If {
            cond, else_branch, ..
        } => {
            f(cond);
            if let Some(s) = else_branch {
                first_conditions(s, f);
            }
        }
        _ => {}
    }
}

/// Whether more than one edge is a clock: neither it nor a part of it is
/// read in the block.
fn several_clocks(p: &Process) -> bool {
    let mut read = BTreeSet::new();
    stmt_exprs(&p.body, &mut |e| read.extend(e.signals()));
    let clock = |e: &&Event| e.expr.signals().iter().all(|s| !read.contains(s));
    p.events.iter().filter(clock).count() > 1
}

/// The function being inlined: its result, the flag a `return` sets, and
/// the result width.
#[derive(Clone, Copy)]
struct Func {
    result: u32,
    done: u32,
    width: u32,
}

/// Wires, with whether the assignments are nonblocking.
type Writes = BTreeSet<(u32, bool)>;

struct Module<'a> {
    design: &'a Design,
    id: InstanceId,
    inst: &'a Instance,
    names: &'a HashMap<InstanceId, String>,
    wires: Vec<Wire>,
    taken: HashMap<String, u32>,
    /// Wire of each signal, or `None` for a memory.
    signal_wire: Vec<Option<u32>>,
    cell_names: HashMap<InstanceId, String>,
    /// Position from the right and number of the elements of an array of
    /// undefined modules.
    elements: HashMap<InstanceId, (u32, u32)>,
    memories: HashMap<SignalId, Memory>,
    memory_writes: Vec<MemoryWrite>,
    zmuxes: Vec<ZMux>,
    /// The held `?:` that give bits of a wire.
    held: HashMap<u32, Vec<usize>>,
    /// Wires of `wor` (true) and `wand` nets, and the drivers of each.
    wired: HashMap<u32, Wired>,
    /// The output with what the module itself drives, for each wired net of
    /// another module.
    outward: HashMap<u32, u32>,
    releases: Releases,
    /// What drives a wired net and cannot be combined with other drivers:
    /// the net, the place, what it is, and 1 when it is not in `wired`.
    joined: Vec<(u32, Span, &'static str, usize)>,
    locals: HashMap<String, u32>,
    /// What each `else if` of the open chains and those after it write.
    chains: HashMap<*const Stmt, Rc<Writes>>,
    /// Whether the process runs on a clock edge.
    clocked: bool,
    cells: String,
    procs: String,
    connects: Vec<(Sig, Sig)>,
    next: u32,
    diags: Vec<Diagnostic>,
    sources: Option<&'a SourceDb>,
    /// What the next cell is for.
    at: Span,
    blk: HashMap<u32, Rc<Sig>>,
    nba: HashMap<u32, Rc<Sig>>,
    span: Span,
    func: Option<Func>,
    inlining: Vec<String>,
    /// Calls and statements inside calls expanded so far.
    expanded: (usize, usize),
    /// Whether the outermost open call is given up, and reported.
    abandoned: bool,
    /// Inside a recursive function: cells with constant inputs are computed.
    folding: usize,
    calls: HashMap<FunctionCall, (Sig, Vec<Sig>)>,
    /// Bits that something other than an initial value drives.
    driven: HashSet<(u32, u32)>,
    /// Those that a continuous assignment or an output of an instance drives.
    connected: HashSet<(u32, u32)>,
    /// Assignments of nothing but z.
    released: Vec<Sig>,
    /// First values of signals of other instances.
    starts: Vec<Start>,
    /// Initial values by wire and bit.
    initial: BTreeMap<(u32, u32), B>,
    /// Signals that something other than an initial value uses.
    used: Option<BTreeSet<SignalId>>,
    /// What functions read besides their arguments.
    function_reads: HashMap<String, Rc<Vec<SignalId>>>,
    hier: &'a Hier,
    hier_wires: HashMap<SignalId, u32>,
    ifaces: &'a Ifaces,
    /// Wires of interface signals: those of interfaces instantiated here,
    /// and the ports for interfaces bound to interface ports.
    foreign: HashMap<SignalId, u32>,
    /// Bits the current process assigns on some path, per wire.
    assigned: HashMap<u32, Vec<bool>>,
    /// Resets of the current process that several edges start.
    resets: Vec<Reset>,
    /// Extra connections of child cells: port name and the wire on it.
    extra: HashMap<String, Vec<(String, u32)>>,
    /// Cells of instances, whose extra connections come at a position in
    /// `cells`.
    instances: Vec<Cell>,
}

/// The cell of an instance: where its text ends and what is on its outputs.
struct Cell {
    child: InstanceId,
    end: usize,
    outputs: Vec<(Arc<str>, Sig)>,
}

impl<'a> Module<'a> {
    fn new(
        design: &'a Design,
        id: InstanceId,
        names: &'a HashMap<InstanceId, String>,
        hier: &'a Hier,
        ifaces: &'a Ifaces,
        sources: Option<&'a SourceDb>,
    ) -> Self {
        Module {
            design,
            id,
            inst: &design[id],
            names,
            wires: Vec::new(),
            taken: HashMap::new(),
            signal_wire: Vec::new(),
            cell_names: HashMap::new(),
            elements: HashMap::new(),
            memories: HashMap::new(),
            memory_writes: Vec::new(),
            zmuxes: Vec::new(),
            held: HashMap::new(),
            wired: HashMap::new(),
            outward: HashMap::new(),
            releases: Releases::default(),
            joined: Vec::new(),
            locals: HashMap::new(),
            chains: HashMap::new(),
            clocked: false,
            cells: String::new(),
            procs: String::new(),
            connects: Vec::new(),
            next: 0,
            diags: Vec::new(),
            sources,
            at: design[id].span,
            blk: HashMap::new(),
            nba: HashMap::new(),
            span: design[id].span,
            func: None,
            inlining: Vec::new(),
            expanded: (0, 0),
            abandoned: false,
            starts: Vec::new(),
            folding: 0,
            calls: HashMap::new(),
            driven: HashSet::new(),
            connected: HashSet::new(),
            released: Vec::new(),
            initial: BTreeMap::new(),
            used: None,
            function_reads: HashMap::new(),
            hier,
            hier_wires: HashMap::new(),
            ifaces,
            foreign: HashMap::new(),
            assigned: HashMap::new(),
            resets: Vec::new(),
            extra: HashMap::new(),
            instances: Vec::new(),
        }
    }

    fn fresh(&mut self) -> u32 {
        self.next += 1;
        self.next
    }

    fn add_wire(&mut self, name: String, width: u32, signed: bool) -> u32 {
        let name = self.unique(name);
        let id = self.wires.len() as u32;
        self.taken.insert(name.clone(), id);
        self.wires.push(Wire {
            attributes: String::new(),
            name,
            width: width.max(1),
            signed,
            port: None,
            hidden: false,
        });
        id
    }

    fn temp(&mut self, name: &str, width: u32) -> Sig {
        let w = self.add_wire(name.to_string(), width, false);
        self.bits(w)
    }

    fn bits(&self, wire: u32) -> Sig {
        (0..self.wires[wire as usize].width)
            .map(|i| B::W(wire, i))
            .collect()
    }

    fn unsupported(&mut self, span: Span, what: &str) {
        self.diags.push(Diagnostic::new(
            Code::RtlilUnsupported,
            span,
            format!("{what} has no rtlil form"),
        ));
    }

    fn build(&mut self) {
        let inst = self.inst;
        let hier = self.hier;
        let ports = self
            .names
            .get(&self.id)
            .and_then(|n| hier.ports.get(n))
            .map_or(&[][..], Vec::as_slice);
        let shared: Vec<usize> = ports
            .iter()
            .filter(|p| p.from.is_none())
            .map(|p| p.signal)
            .collect();
        self.memories = memory::memories(self.design, self.id, &shared);
        let mixed = self.names.get(&self.id).filter(|n| hier.mixed.contains(*n));
        if mixed.is_some() {
            let what = "a hierarchical name that means another signal in each instance";
            self.unsupported(inst.span, what);
        }
        self.name_cells();
        for (i, s) in inst.signals.iter().enumerate() {
            if self.memories.contains_key(&SignalId::new(self.id, i)) {
                self.signal_wire.push(None);
                continue;
            }
            let w = self.add_wire(
                ident(&s.name),
                total_width(s),
                s.ty.signed && s.ty.unpacked.is_empty(),
            );
            self.wires[w as usize].attributes = self.marks(&s.attributes, s.span);
            self.signal_wire.push(Some(w));
            self.combine(w, inst, &s.name);
        }
        for (k, p) in inst.ports.iter().enumerate() {
            let dir = match p.direction {
                Direction::In => "input",
                Direction::Out => "output",
                Direction::InOut => "inout",
                Direction::Interface => continue,
                _ => {
                    self.unsupported(p.span, &format!("port '{}' of this direction", p.name));
                    continue;
                }
            };
            let index = inst.signals.iter().position(|s| s.name == p.name);
            match index.and_then(|i| self.signal_wire[i]) {
                Some(w) => self.wires[w as usize].port = Some((dir, k + 1)),
                None => self.unsupported(p.span, &format!("port '{}'", p.name)),
            }
        }
        let mut index = inst.ports.len();
        for hp in ports {
            let own = self.signal_wire.get(hp.signal).copied().flatten();
            let wire = match (&hp.from, own) {
                (None, Some(w))
                    if self.design.expanded
                        && self.wires[w as usize].port.is_some_and(|p| p.0 == "input") =>
                {
                    let out = self.add_wire(ident(&hp.name), hp.width, false);
                    let (dst, src) = (self.bits(out), self.bits(w));
                    self.connects.push((dst, src));
                    out
                }
                (None, Some(w)) => w,
                _ => self.add_wire(ident(&hp.name), hp.width, false),
            };
            if self.wired.contains_key(&wire) && hp.driven.contains(&false) {
                let span = inst.signals.get(hp.signal).map_or(inst.span, |s| s.span);
                self.unsupported(span, "a wired net that another module drives");
            }
            match self.wires[wire as usize].port {
                None if hp.both => {
                    index += 1;
                    self.wires[wire as usize].port = Some(("inout", index));
                }
                None => {
                    self.share(wire, &hp.driven, &mut index);
                }
                Some(("output", _)) => {}
                Some(("inout", _)) if !hp.driven.contains(&false) => {}
                Some(_) => {
                    let span = inst.signals.get(hp.signal).map_or(inst.span, |s| s.span);
                    self.unsupported(span, "a reference to an input port of another instance");
                }
            }
            if let Some((child, port)) = &hp.from {
                self.extra
                    .entry(child.clone())
                    .or_default()
                    .push((port.clone(), wire));
            }
        }
        self.interface_wires(&mut index);
        let ups = self
            .names
            .get(&self.id)
            .and_then(|n| hier.ups.get(n))
            .map_or(&[][..], Vec::as_slice);
        for up in ups {
            self.foreign_wire(&up.name, up.width, up.signal, &up.driven, &mut index);
        }
        let initial = |p: &&Process| p.kind == ProcessKind::Initial;
        for p in inst.processes.iter().filter(|p| !initial(p)) {
            self.process(p);
        }
        let design = self.design;
        let interfaces = own_interfaces(design, self.id);
        // An interface's own assignments and procedures run here, where its
        // signals are.
        for &i in &interfaces {
            self.inst = &design[i];
            for p in self.inst.processes.iter().filter(|p| !initial(p)) {
                self.process(p);
            }
        }
        for &i in &interfaces {
            if let Some(parent) = design[i].parent.filter(|p| *p != self.id) {
                self.inst = &design[parent];
                self.interface_connections(i);
            }
        }
        self.inst = inst;
        // What one instance reads in another is a connection of both.
        let reads = hier.reads.get(&self.id).into_iter().flat_map(HashMap::keys);
        for s in reads.copied().collect::<BTreeSet<_>>() {
            self.signal_wire(s, inst.span);
        }
        for &child in &inst.children {
            self.instance(child);
        }
        for j in joined(inst) {
            self.join(j);
        }
        for p in inst.processes.iter().filter(initial) {
            self.process(p);
        }
        for &i in &interfaces {
            self.inst = &design[i];
            for p in self.inst.processes.iter().filter(initial) {
                self.process(p);
            }
        }
        self.inst = inst;
        self.extra_connections();
        self.write_released();
        self.take_starts();
        self.initial_values();
        self.memory_contents();
        self.write_wired();
        self.write_held_muxes();
    }

    /// Connects nets that are one net.
    fn join(&mut self, j: &Joined) {
        let mut sides = [Vec::new(), Vec::new()];
        for (side, bits) in j.sides.iter().zip(&mut sides) {
            let mut nets = Vec::new();
            side.iter().for_each(|e| flatten_lvalue(e, &mut nets));
            for e in nets.iter().rev() {
                let Target::Bits(p) = self.target(e) else {
                    return self.unsupported(j.span, "this connection of nets");
                };
                let ExprKind::Signal { signal, .. } = e.kind else {
                    continue;
                };
                let name = self.inst.signals.get(signal.index()).map(|s| &s.name);
                let direct = name.is_some_and(|n| drives_itself(self.design, self.id, n));
                bits.extend((p.lsb..p.lsb + p.width).map(|i| (B::W(p.wire, i), direct)));
            }
        }
        let [a, b] = sides;
        for run in a
            .into_iter()
            .zip(b)
            .collect::<Vec<_>>()
            .chunk_by(|x, y| x.1 .1 == y.1 .1)
        {
            let (a, b): (Sig, Sig) = run.iter().map(|(a, b)| (a.0, b.0)).unzip();
            self.connects.push(match run.first() {
                Some((_, (_, true))) => (a, b),
                _ => (b, a),
            });
        }
    }

    /// `name`, or one made of it when a wire, cell or memory has it already.
    fn unique(&mut self, name: String) -> String {
        match self.taken.contains_key(&name) {
            true => format!("{name}${}", self.fresh()),
            false => name,
        }
    }

    /// Gives the cells of instances and the memories their names: only the
    /// ports of the module come first.
    fn name_cells(&mut self) {
        let design = self.design;
        for p in &self.inst.ports {
            self.taken.insert(ident(&p.name), u32::MAX);
        }
        let children = &self.inst.children;
        let cells = children.iter().copied();
        for c in cells.filter(|&c| design[c].kind != InstanceKind::Interface) {
            let name = self.unique(ident(relative_path(design, c)));
            self.taken.insert(name.clone(), u32::MAX);
            self.cell_names.insert(c, name);
        }
        let mut memories: Vec<SignalId> = self.memories.keys().copied().collect();
        memories.sort_unstable();
        for s in memories {
            let Some(name) = self.memories.get(&s).map(|m| m.name.clone()) else {
                continue;
            };
            let name = self.unique(name);
            self.taken.insert(name.clone(), u32::MAX);
            if let Some(m) = self.memories.get_mut(&s) {
                m.name = name;
            }
        }
        for p in &self.inst.ports {
            self.taken.remove(&ident(&p.name));
        }
        let elements = cell_arrays(design, self.id).into_iter();
        self.elements = elements.map(|(c, k, count)| (c, (k, count))).collect();
    }

    /// Notes that the drivers of a wire are combined, when it is a wired net.
    fn combine(&mut self, wire: u32, inst: &Instance, name: &str) {
        if let Some(or) = wired(inst, name) {
            self.wired.insert(wire, (or, Vec::new()));
        }
    }

    /// Makes a port of a wire for a signal that other modules use too. It is
    /// an output when the module drives bits of it, those in `driven`, and
    /// then gets the others through an input of their own.
    fn share(&mut self, wire: u32, driven: &[bool], index: &mut usize) {
        let output = driven.contains(&true);
        *index += 1;
        let dir = if output { "output" } else { "input" };
        self.wires[wire as usize].port = Some((dir, *index));
        if !output || !driven.contains(&false) {
            return;
        }
        let Wire { name, width, .. } = &self.wires[wire as usize];
        let (name, width) = (input_of(name), *width);
        let from = self.add_wire(name, width, false);
        *index += 1;
        self.wires[from as usize].port = Some(("input", *index));
        let outside = (0..width).filter(|&i| driven.get(i as usize) == Some(&false));
        self.driven.extend(outside.clone().map(|i| (wire, i)));
        let pair = |i| (B::W(wire, i), B::W(from, i));
        self.connects.push(outside.map(pair).unzip());
    }

    /// The wire and the port for a signal of another instance. A wired net
    /// that the module drives is read from an input beside the output, which
    /// has only what the module drives.
    fn foreign_wire(
        &mut self,
        name: &str,
        width: u32,
        signal: SignalId,
        driven: &[bool],
        index: &mut usize,
    ) {
        let owner = &self.design[signal.instance()];
        let Some(s) = owner.signals.get(signal.index()) else {
            return;
        };
        let mut wire = self.add_wire(ident(name), width, false);
        if driven.contains(&true) && wired(owner, &s.name).is_some() {
            *index += 1;
            self.wires[wire as usize].port = Some(("output", *index));
            let from = self.add_wire(input_of(&ident(name)), width, false);
            self.outward.insert(from, wire);
            wire = from;
            self.share(wire, &[], index);
        } else {
            self.share(wire, driven, index);
        }
        self.combine(wire, owner, &s.name);
        self.foreign.insert(signal, wire);
    }

    /// What `wire` is connected to at a child that makes port `port` of it
    /// with [`Module::share`].
    fn shared(&mut self, port: &str, driven: &[bool], wire: u32) -> Vec<(String, Sig)> {
        let bits = self.bits(wire);
        let drives = |i: usize| driven.get(i) == Some(&true);
        let own: Vec<usize> = (0..bits.len()).filter(|&i| drives(i)).collect();
        self.driven.extend(own.iter().map(|&i| (wire, i as u32)));
        if own.is_empty() {
            return vec![(port.to_string(), bits)];
        }
        let combined = self.wired.contains_key(&wire);
        let outputs = self.own_driver(own.iter().map(|&i| bits[i]).collect());
        if !combined && !driven.contains(&false) {
            return vec![(port.to_string(), outputs)];
        }
        if !driven.contains(&false) {
            return vec![(port.to_string(), outputs), (input_of(port), bits)];
        }
        let n = self.fresh();
        let mut from = self.temp(&format!("$unconnected${n}"), bits.len() as u32);
        let mut to = vec![X; bits.len()];
        for (i, &b) in bits.iter().enumerate() {
            if combined || !drives(i) {
                to[i] = b;
            }
        }
        for (i, b) in own.into_iter().zip(outputs) {
            from[i] = b;
        }
        vec![(port.to_string(), from), (input_of(port), to)]
    }

    /// Wires for the signals of interfaces instantiated here, and ports for
    /// those of interfaces bound to interface ports.
    fn interface_wires(&mut self, index: &mut usize) {
        let design = self.design;
        let inst = self.inst;
        for c in own_interfaces(design, self.id) {
            let rel = path_below(design, c, self.id);
            for (k, s) in design[c].signals.iter().enumerate() {
                let signed = s.ty.signed && s.ty.unpacked.is_empty();
                let w = self.add_wire(ident(&format!("{rel}.{}", s.name)), total_width(s), signed);
                self.wires[w as usize].attributes = self.marks(&s.attributes, s.span);
                self.combine(w, &design[c], &s.name);
                self.foreign.insert(SignalId::new(c, k), w);
            }
        }
        let Some(spec) = self.names.get(&self.id) else {
            return;
        };
        let behind: HashMap<_, _> = interfaces_behind(design, inst).into_iter().collect();
        for ip in self.ifaces.ports(spec) {
            let Some(sig) = ip.signal(&behind) else {
                continue;
            };
            self.foreign_wire(&ip.name, ip.width, sig, &ip.driven, index);
        }
    }

    /// The ports of an interface instantiated here are its wires.
    fn interface_connections(&mut self, child: InstanceId) {
        let c = &self.design[child];
        for (conn, port, k) in connected(c) {
            let direction = port.map(|p| p.direction);
            let Some(e) = conn.expr.as_ref() else {
                continue;
            };
            let wire = k.and_then(|k| self.foreign.get(&SignalId::new(child, k)).copied());
            match (wire, direction) {
                (_, Some(Direction::Interface)) => {}
                (Some(w), Some(Direction::In)) => {
                    let width = self.wires[w as usize].width;
                    let value = self.value(e, width);
                    self.driven.extend((0..width).map(|i| (w, i)));
                    self.connects.push((self.bits(w), value));
                }
                (Some(w), Some(Direction::Out)) => {
                    let bits = self.bits(w);
                    let signed = self.wires[w as usize].signed;
                    let width = bits.len() as u32;
                    let targets = self.port_targets(child, conn, e, width, Some(signed));
                    self.connects.push((targets, bits));
                }
                _ => self.unsupported(conn.span, "this interface port connection"),
            }
        }
    }

    /// The bits that an output port of `width` bits drives when it is
    /// connected to `e`. With `extend`, the bits of `e` above get the sign,
    /// when it is true, or zeros.
    fn port_targets(
        &mut self,
        child: InstanceId,
        conn: &Connection,
        e: &Expr,
        width: u32,
        extend: Option<bool>,
    ) -> Sig {
        let mut bits = Vec::new();
        let mut lhs = Vec::new();
        flatten_lvalue(e, &mut lhs);
        for x in lhs.iter().rev() {
            match self.target(x) {
                Target::Bits(p) => {
                    let mut net: Sig = (p.lsb..p.lsb + p.width).map(|i| B::W(p.wire, i)).collect();
                    self.driven
                        .extend((p.lsb..p.lsb + p.width).map(|i| (p.wire, i)));
                    let or = self.wired.get(&p.wire).map(|w| w.0);
                    if extend.is_some() {
                        self.connected
                            .extend((p.lsb..p.lsb + p.width).map(|i| (p.wire, i)));
                        if or.is_some_and(|or| self.lets_go(child, &conn.port, or)) {
                            let what = "an output that can be z";
                            self.joined.push((p.wire, conn.span, what, 1));
                        } else {
                            net = self.own_driver(net);
                        }
                    } else if self.wired.contains_key(&p.wire)
                        && drives(self.design, child, &conn.port)
                    {
                        self.joined.push((p.wire, conn.span, "an inout port", 1));
                    }
                    bits.extend(net);
                }
                other => {
                    let w = Self::target_width(&other);
                    let n = self.fresh();
                    bits.extend(self.temp(&format!("$unconnected${n}"), w));
                }
            }
        }
        if bits.len() < width as usize {
            let n = self.fresh();
            let extra = width as usize - bits.len();
            bits.extend(self.temp(&format!("$unconnected${n}"), extra as u32));
        }
        let above = bits.split_off(width as usize);
        if let Some(signed) = extend.filter(|_| !above.is_empty()) {
            // LRM 23.3.3: as if the port were assigned to the net.
            let sign = bits.last().filter(|_| signed);
            let fill = vec![*sign.unwrap_or(&ZERO); above.len()];
            self.connects.push((above, fill));
        }
        bits
    }

    /// Initial values of registers become init rules; a variable that nothing
    /// else drives keeps its initial value for good.
    fn initial_values(&mut self) {
        let mut updates: Vec<(Sig, Sig)> = Vec::new();
        for ((wire, bit), value) in std::mem::take(&mut self.initial) {
            // The default of a structure member is only a start value.
            if self.connected.contains(&(wire, bit)) {
                continue;
            }
            let port = self.wires[wire as usize].port.map(|(dir, _)| dir);
            let fixed =
                !self.driven.contains(&(wire, bit)) && matches!(port, None | Some("output"));
            let rules = if fixed {
                &mut self.connects
            } else {
                &mut updates
            };
            match rules.last_mut() {
                Some((dst, src)) if dst.last() == Some(&B::W(wire, bit.wrapping_sub(1))) => {
                    dst.push(B::W(wire, bit));
                    src.push(value);
                }
                _ => rules.push((vec![B::W(wire, bit)], vec![value])),
            }
        }
        if !updates.is_empty() {
            self.write_process(&Case::default(), &updates, &Sync::Init);
        }
    }

    fn memory_contents(&mut self) {
        let mut memories: Vec<(SignalId, Memory)> =
            self.memories.iter().map(|(s, m)| (*s, m.clone())).collect();
        memories.sort_by_key(|(s, _)| *s);
        for (_, m) in memories {
            let Some(words) = m.contents() else { continue };
            let n = self.fresh();
            let data: Sig = words.iter().flat_map(konst).collect();
            let mut text = format!("  cell $meminit $meminit{}${n}\n", m.name);
            let _ = writeln!(text, "    parameter \\MEMID {:?}", m.name);
            for (k, v) in [
                ("ABITS", 32),
                ("WIDTH", m.word),
                ("WORDS", m.size),
                ("PRIORITY", n),
            ] {
                let _ = writeln!(text, "    parameter \\{k} {v}");
            }
            let _ = writeln!(text, "    connect \\ADDR {}", self.text(&int_sig(0, 32)));
            let _ = writeln!(text, "    connect \\DATA {}", self.text(&data));
            text.push_str("  end\n");
            self.add_cell(&text);
        }
    }

    /// Whether anything but initial values uses a signal.
    fn is_read(&mut self, wire: u32) -> bool {
        let w = &self.wires[wire as usize];
        if w.port.is_some() || w.hidden {
            return true;
        }
        let inst = self.inst;
        let design = self.design;
        let used = self.used.get_or_insert_with(|| {
            let mut used = BTreeSet::new();
            let mut note = |e: &Expr| {
                if let ExprKind::Signal { signal, .. } | ExprKind::Dynamic { signal, .. } = &e.kind
                {
                    used.insert(*signal);
                }
            };
            for p in inst
                .processes
                .iter()
                .filter(|p| p.kind != ProcessKind::Initial)
            {
                p.events.iter().for_each(|e| e.expr.visit(&mut note));
                stmt_exprs(&p.body, &mut note);
            }
            for f in &inst.functions {
                stmt_exprs(&f.body, &mut note);
            }
            for &c in &inst.children {
                for e in design[c].connections.iter().filter_map(|c| c.expr.as_ref()) {
                    e.visit(&mut note);
                }
            }
            used
        });
        let of_wire =
            |s: &SignalId| self.signal_wire.get(s.index()).copied().flatten() == Some(wire);
        used.iter().any(of_wire)
    }

    fn write(&self, name: &str, out: &mut String) {
        let _ = writeln!(out, "module {}", ident(name));
        for w in self.wires.iter().filter(|w| !w.hidden) {
            out.push_str(&w.attributes);
            out.push_str("  wire");
            if w.width != 1 {
                let _ = write!(out, " width {}", w.width);
            }
            if let Some((dir, k)) = w.port {
                let _ = write!(out, " {dir} {k}");
            }
            if w.signed {
                out.push_str(" signed");
            }
            let _ = writeln!(out, " {}", w.name);
        }
        let mut memories: Vec<(&SignalId, &Memory)> = self.memories.iter().collect();
        memories.sort_by_key(|(s, _)| **s);
        for (signal, m) in memories {
            if let Some(s) = self.inst.signals.get(signal.index()) {
                out.push_str(&self.marks(&s.attributes, s.span));
            }
            let _ = writeln!(out, "  memory width {} size {} {}", m.word, m.size, m.name);
        }
        out.push_str(&self.cells);
        out.push_str(&self.procs);
        for (a, b) in &self.connects {
            let _ = writeln!(out, "  connect {} {}", self.text(a), self.text(b));
        }
        out.push_str("end\n");
    }

    /// RTLIL SigSpec text, most significant chunk first.
    fn text(&self, s: &Sig) -> String {
        let mut chunks: Vec<String> = Vec::new();
        let mut i = s.len();
        while i > 0 {
            match s[i - 1] {
                B::C(_) => {
                    let mut j = i;
                    while j > 0 && matches!(s[j - 1], B::C(_)) {
                        j -= 1;
                    }
                    let digits: String = s[j..i]
                        .iter()
                        .rev()
                        .map(|b| match b {
                            B::C(c) => *c as char,
                            B::W(..) => '0',
                        })
                        .collect();
                    chunks.push(format!("{}'{}", i - j, digits));
                    i = j;
                }
                B::W(w, hi) => {
                    let mut j = i - 1;
                    let mut lo = hi;
                    while j > 0 && lo > 0 && s[j - 1] == B::W(w, lo - 1) {
                        j -= 1;
                        lo -= 1;
                    }
                    let wire = &self.wires[w as usize];
                    let name = &wire.name;
                    chunks.push(if lo == 0 && hi + 1 == wire.width {
                        name.clone()
                    } else if lo == hi {
                        format!("{name} [{hi}]")
                    } else {
                        format!("{name} [{hi}:{lo}]")
                    });
                    i = j;
                }
            }
        }
        match chunks.len() {
            0 => "{ }".to_string(),
            1 => chunks.swap_remove(0),
            _ => format!("{{ {} }}", chunks.join(" ")),
        }
    }

    fn marks(&self, list: &[Attribute], span: Span) -> String {
        attributes("  ", list, self.sources, span)
    }

    fn add_cell(&mut self, text: &str) {
        let marks = self.marks(&[], self.at);
        self.cells.push_str(&marks);
        self.cells.push_str(text);
    }

    fn cell(&mut self, ty: &str, params: &[(&str, u32)], ports: &[(&str, &Sig)], y: u32) -> Sig {
        if self.folding > 0 {
            if let Some(v) = fold::fold(ty, params, ports, y) {
                return v;
            }
        }
        let n = self.fresh();
        let name = format!("{ty}${n}");
        let out = self.temp(&format!("{name}_Y"), y);
        let mut text = format!("  cell {ty} {name}\n");
        for (k, v) in params {
            let _ = writeln!(text, "    parameter \\{k} {v}");
        }
        for (p, s) in ports {
            let _ = writeln!(text, "    connect \\{p} {}", self.text(s));
        }
        let _ = writeln!(text, "    connect \\Y {}\n  end", self.text(&out));
        self.add_cell(&text);
        out
    }

    fn unary(&mut self, ty: &str, a: &Sig, signed: bool, y: u32) -> Sig {
        let params = [
            ("A_SIGNED", u32::from(signed)),
            ("A_WIDTH", a.len() as u32),
            ("Y_WIDTH", y),
        ];
        self.cell(ty, &params, &[("A", a)], y)
    }

    fn binary(&mut self, ty: &str, a: &Sig, b: &Sig, signed: (bool, bool), y: u32) -> Sig {
        let params = [
            ("A_SIGNED", u32::from(signed.0)),
            ("B_SIGNED", u32::from(signed.1)),
            ("A_WIDTH", a.len() as u32),
            ("B_WIDTH", b.len() as u32),
            ("Y_WIDTH", y),
        ];
        self.cell(ty, &params, &[("A", a), ("B", b)], y)
    }

    fn mux(&mut self, sel: &Sig, then: &Sig, els: &Sig) -> Sig {
        let w = then.len() as u32;
        if (self.has_z(then) || self.has_z(els)) && then.len() == els.len() && sel.len() == 1 {
            match sel[0] {
                ONE => return then.clone(),
                ZERO => return els.clone(),
                _ => {}
            }
            let mut out = Sig::new();
            for (from, to) in self.runs(&[then, els]) {
                let (then, els) = (then[from..to].to_vec(), els[from..to].to_vec());
                if self.has_z(&then) || self.has_z(&els) {
                    out.extend(self.hold(sel, then, els));
                } else {
                    out.extend(self.mux(sel, &then, &els));
                }
            }
            return out;
        }
        self.cell(
            "$mux",
            &[("WIDTH", w)],
            &[("A", els), ("B", then), ("S", sel)],
            w,
        )
    }

    fn hold(&mut self, sel: &Sig, then: Sig, els: Sig) -> Sig {
        let n = self.fresh();
        let wire = self.add_wire(format!("$mux${n}_Y"), then.len() as u32, false);
        self.held.insert(wire, vec![self.zmuxes.len()]);
        let y = self.bits(wire);
        self.zmuxes.push(ZMux {
            span: self.at,
            y: y.clone(),
            sel: sel.clone(),
            then,
            els,
            driver: false,
        });
        y
    }

    /// Whether some bits of a value are z or come from a held `?:`.
    fn has_z(&self, v: &Sig) -> bool {
        v.iter().any(|b| match b {
            B::W(w, _) => !self.held.is_empty() && self.held.contains_key(w),
            B::C(_) => *b == Z,
        })
    }

    /// The held `?:` that gives a bit, and the position of the bit in it.
    fn holder(&self, bit: B) -> Option<(usize, usize)> {
        let B::W(wire, at) = bit else {
            return None;
        };
        self.held.get(&wire)?.iter().find_map(|&k| {
            let y = &self.zmuxes[k].y;
            match y.first() {
                Some(&B::W(_, low)) if low <= at && ((at - low) as usize) < y.len() => {
                    Some((k, (at - low) as usize))
                }
                _ => None,
            }
        })
    }

    /// Parts of the values in each of which every value is all z, a whole
    /// held `?:` or has no z.
    fn runs(&mut self, values: &[&Sig]) -> Vec<(usize, usize)> {
        let width = values.iter().map(|v| v.len()).min().unwrap_or(0);
        let mut cuts = vec![0];
        for i in 1..width {
            let joined = |v: &&Sig| match (self.holder(v[i - 1]), self.holder(v[i])) {
                (Some((k, a)), Some((l, b))) => k == l && a + 1 == b,
                (None, None) => (v[i - 1] == Z) == (v[i] == Z),
                _ => false,
            };
            if !values.iter().all(joined) {
                cuts.push(i);
            }
        }
        for v in values {
            for &at in &cuts {
                self.split_before(v[at]);
                if at > 0 {
                    self.split_after(v[at - 1]);
                }
            }
            if let Some(&last) = v[..width].last() {
                self.split_after(last);
            }
        }
        cuts.push(width);
        cuts.windows(2).map(|w| (w[0], w[1])).collect()
    }

    fn split_after(&mut self, bit: B) {
        if let B::W(wire, at) = bit {
            self.split_before(B::W(wire, at + 1));
        }
    }

    /// Makes `bit` the lowest one of the held `?:` that gives it.
    fn split_before(&mut self, bit: B) {
        let mut todo = vec![bit];
        while let Some(bit) = todo.pop() {
            let (Some((k, at)), B::W(wire, _)) = (self.holder(bit), bit) else {
                continue;
            };
            if at == 0 {
                continue;
            }
            let z = &mut self.zmuxes[k];
            let upper = ZMux {
                span: z.span,
                y: z.y.split_off(at),
                sel: z.sel.clone(),
                then: z.then.split_off(at),
                els: z.els.split_off(at),
                driver: z.driver,
            };
            todo.extend(upper.then.first().into_iter().chain(upper.els.first()));
            self.held.entry(wire).or_default().push(self.zmuxes.len());
            self.zmuxes.push(upper);
        }
    }

    /// The data and the one-bit enable of a value that is z where a held
    /// `?:` says; `None` for a value with z bits elsewhere.
    fn tristate(&mut self, v: &Sig) -> Option<(Sig, Sig)> {
        if !v.is_empty() && v.iter().all(|&b| b == Z) {
            return Some((vec![X; v.len()], vec![ZERO]));
        }
        let holder = v.first().and_then(|&b| self.holder(b)).map(|h| h.0);
        let Some(k) = holder.filter(|&k| self.zmuxes[k].y == *v) else {
            return (!self.has_z(v)).then(|| (v.clone(), vec![ONE]));
        };
        self.zmuxes[k].driver = true;
        let (sel, then, els) = {
            let z = &self.zmuxes[k];
            (z.sel.clone(), z.then.clone(), z.els.clone())
        };
        let (dt, et) = self.tristate(&then)?;
        let (de, ee) = self.tristate(&els)?;
        let data = match (et.as_slice(), ee.as_slice()) {
            ([ZERO], _) => de,
            (_, [ZERO]) => dt,
            _ => self.mux(&sel, &dt, &de),
        };
        let enable = match (et.as_slice(), ee.as_slice()) {
            ([ONE], [ZERO]) => sel,
            ([ZERO], [ONE]) => self.unary("$not", &sel, false, 1),
            _ => self.mux(&sel, &et, &ee),
        };
        Some((data, enable))
    }

    /// Drives `dst` from a continuous assignment: a `$tribuf` for a value
    /// with an enable, so that several drivers may share the net.
    fn drive(&mut self, dst: Sig, value: Sig) {
        if self.has_z(&value) {
            for (from, to) in self.runs(&[&value]) {
                self.drive_part(dst[from..to].to_vec(), value[from..to].to_vec());
            }
        } else {
            self.drive_part(dst, value);
        }
    }

    fn drive_part(&mut self, dst: Sig, value: Sig) {
        let wire = match dst.first() {
            Some(&B::W(w, _)) if dst.iter().all(|b| matches!(b, B::W(x, _) if *x == w)) => Some(w),
            _ => None,
        };
        let wired = wire.and_then(|w| self.wired.get(&w)).map(|w| w.0);
        if wired.is_none() && value.iter().all(|&b| b == Z) {
            self.released.push(dst);
            return;
        }
        let bits = dst.iter().filter_map(|&b| match b {
            B::W(wire, bit) => Some((wire, bit)),
            B::C(_) => None,
        });
        self.driven.extend(bits.clone());
        self.connected.extend(bits);
        // Another driver may have the same value.
        let holder = value.first().and_then(|&b| self.holder(b));
        let held = holder.is_some_and(|(k, _)| !self.zmuxes[k].driver);
        let found = if self.has_z(&value) {
            self.tristate(&value)
        } else {
            None
        };
        if let (Some(or), Some(wire)) = (wired, wire) {
            // LRM 6.6.3: z leaves the result to the other drivers.
            let none = vec![if or { ZERO } else { ONE }; dst.len()];
            let given = match found {
                Some((data, enable)) if enable == [ONE] => data,
                Some((_, enable)) if enable == [ZERO] => none,
                Some((data, enable)) => self.mux(&enable, &data, &none),
                None => value.clone(),
            };
            if held {
                self.connects.push((value, given.clone()));
            }
            if let Some((_, drivers)) = self.wired.get_mut(&wire) {
                drivers.push((dst, given));
            }
            return;
        }
        match found {
            Some((data, enable)) if enable != [ONE] => {
                self.tribuf(&dst, &data, &enable);
                if held {
                    // What else reads the value reads the net.
                    self.connects.push((value, dst));
                }
            }
            Some((data, _)) => self.connects.push((dst, data)),
            None => self.connects.push((dst, value)),
        }
    }

    fn tribuf(&mut self, net: &Sig, data: &Sig, enable: &Sig) {
        let n = self.fresh();
        let text = format!(
            "  cell $tribuf $tribuf${n}\n    parameter \\WIDTH {}\n    connect \\A {}\n    connect \\EN {}\n    connect \\Y {}\n  end\n",
            net.len(),
            self.text(data),
            self.text(enable),
            self.text(net),
        );
        self.add_cell(&text);
    }

    /// A tristate cell that is always off, for the bits of the module that
    /// are only ever assigned z.
    fn write_released(&mut self) {
        for net in std::mem::take(&mut self.released) {
            let alone = |b: &B| match *b {
                B::W(wire, bit) => {
                    let port = self.wires[wire as usize].port;
                    let outside = port.is_some_and(|(direction, _)| direction == "inout");
                    !outside && !self.driven.contains(&(wire, bit))
                }
                B::C(_) => false,
            };
            let net: Sig = net.iter().copied().filter(alone).collect();
            self.driven.extend(net.iter().filter_map(|&b| match b {
                B::W(wire, bit) => Some((wire, bit)),
                B::C(_) => None,
            }));
            if !net.is_empty() {
                self.tribuf(&net, &vec![X; net.len()], &vec![ZERO]);
            }
        }
    }

    /// Whether an output of an instance leaves a net with z to its other
    /// drivers. One that is a wired net of the same kind gives them no z.
    fn lets_go(&mut self, id: InstanceId, port: &str, or: bool) -> bool {
        let design = self.design;
        let inst = &design[id];
        let Some(index) = inst.signals.iter().position(|s| s.name == port) else {
            return false;
        };
        let signal = SignalId::new(id, index);
        let below = subtree(design, id);
        wired(inst, port) != Some(or) && self.releases.can_be_z(design, below, signal)
    }

    /// What an output that drives `net` is connected to: a wire of its own
    /// where the drivers of the net are combined.
    fn own_driver(&mut self, net: Sig) -> Sig {
        let wire = net.first().map(|b| match b {
            B::W(w, _) => *w,
            B::C(_) => u32::MAX,
        });
        if !wire.is_some_and(|w| self.wired.contains_key(&w)) {
            return net;
        }
        let n = self.fresh();
        let own = self.temp(&format!("$driver${n}"), net.len() as u32);
        if let Some((_, drivers)) = wire.and_then(|w| self.wired.get_mut(&w)) {
            drivers.push((net, own.clone()));
        }
        own
    }

    /// Combines the drivers of each `wor` and `wand` net, bit by bit
    /// (LRM 6.6.3).
    fn write_wired(&mut self) {
        let mut nets: Vec<(u32, Wired)> = std::mem::take(&mut self.wired).into_iter().collect();
        nets.sort_by_key(|(w, _)| *w);
        for (wire, (or, drivers)) in nets {
            let out = self.outward.get(&wire).copied().unwrap_or(wire);
            let joined = self.joined.iter().filter(|j| j.0 == wire);
            let more: usize = joined.clone().map(|j| j.3).sum();
            let others = more + drivers.len() > 1 || out != wire;
            if let (Some(&(_, span, driver, _)), true) = (joined.clone().next(), others) {
                let what = format!("{driver} on a wired net with other drivers");
                self.unsupported(span, &what);
            }
            let width = self.wires[wire as usize].width as usize;
            let mut bits: Vec<Vec<B>> = vec![Vec::new(); width];
            for (dst, value) in &drivers {
                for (d, v) in dst.iter().zip(value) {
                    if let B::W(_, i) = d {
                        if let Some(slot) = bits.get_mut(*i as usize) {
                            slot.push(*v);
                        }
                    }
                }
            }
            let whole = drivers.len() > 1 && drivers.iter().all(|(d, _)| d.len() == width);
            if whole {
                let mut acc = drivers[0].1.clone();
                for (_, v) in &drivers[1..] {
                    let ty = if or { "$or" } else { "$and" };
                    acc = self.binary(ty, &acc, v, (false, false), width as u32);
                }
                self.connects.push((self.bits(out), acc));
                continue;
            }
            for (i, from) in bits.into_iter().enumerate() {
                let dst = vec![B::W(out, i as u32)];
                match from.len() {
                    0 => {}
                    1 => self.connects.push((dst, from)),
                    _ => {
                        let ty = if or { "$reduce_or" } else { "$reduce_and" };
                        let v = self.unary(ty, &from, false, 1);
                        self.connects.push((dst, v));
                    }
                }
            }
        }
    }

    /// Writes the held `?:` that drive no net as `$mux` cells.
    fn write_held_muxes(&mut self) {
        for z in std::mem::take(&mut self.zmuxes) {
            if z.driver {
                continue;
            }
            let n = self.fresh();
            self.at = z.span;
            let text = format!(
                "  cell $mux $mux${n}\n    parameter \\WIDTH {}\n    connect \\A {}\n    connect \\B {}\n    connect \\S {}\n    connect \\Y {}\n  end\n",
                z.y.len(),
                self.text(&z.els),
                self.text(&z.then),
                self.text(&z.sel),
                self.text(&z.y),
            );
            self.add_cell(&text);
        }
    }

    fn truth(&mut self, e: &Expr) -> Sig {
        let v = self.expr(e, e.width, e.signed);
        if v.iter().all(|b| matches!(b, B::C(_))) {
            let bit = if v.contains(&ONE) {
                ONE
            } else if v.iter().all(|&b| b == ZERO) {
                ZERO
            } else {
                X
            };
            vec![bit]
        } else if v.len() == 1 {
            v
        } else {
            self.unary("$reduce_bool", &v, false, 1)
        }
    }

    fn read(&self, wire: u32, lsb: u32, width: u32) -> Sig {
        let cur = self.blk.get(&wire);
        (lsb..lsb.saturating_add(width))
            .map(|i| match cur.and_then(|c| c.get(i as usize)) {
                Some(&b) => b,
                None if i < self.wires[wire as usize].width => B::W(wire, i),
                None => X,
            })
            .collect()
    }

    fn signal_wire(&mut self, sig: SignalId, span: Span) -> Option<u32> {
        if let Some(&src) = self.hier.sources.get(&(self.id, sig)) {
            return self.signal_wire(src, span);
        }
        if sig.instance() == self.id {
            return self.signal_wire.get(sig.index()).copied().flatten();
        }
        let found = self.outside_wire(sig);
        if found.is_none() {
            self.unsupported(span, "a hierarchical reference that is not downward");
        }
        found
    }

    /// The wire of a signal of another instance.
    fn outside_wire(&mut self, sig: SignalId) -> Option<u32> {
        if let Some(&w) = self.hier_wires.get(&sig).or_else(|| self.foreign.get(&sig)) {
            return Some(w);
        }
        let hier = self.hier;
        let read = hier.reads.get(&self.id)?.get(&sig)?;
        let extra = self.extra.get(&read.child).into_iter().flatten();
        let known = extra.filter(|(p, _)| *p == read.port).map(|x| x.1).next();
        let w = known.unwrap_or_else(|| {
            let w = self.add_wire(ident(&read.wire), read.width, false);
            let extra = self.extra.entry(read.child.clone()).or_default();
            extra.push((read.port.clone(), w));
            w
        });
        self.hier_wires.insert(sig, w);
        Some(w)
    }

    /// The wire of a procedural local, grown to hold `width` bits.
    fn local(&mut self, name: &str, width: u32) -> u32 {
        if let Some(&w) = self.locals.get(name) {
            let wire = &mut self.wires[w as usize];
            wire.width = wire.width.max(width);
            return w;
        }
        let w = self.add_wire(format!("$local\\{name}"), width, false);
        self.locals.insert(name.to_string(), w);
        w
    }

    /// Bit offset `bias + stride * index` as a signed 64-bit value.
    fn offset(&mut self, index: &Expr, stride: i64, bias: i64) -> Sig {
        let i = self.expr(index, index.width, index.signed);
        let i = fit(i, 64, index.signed);
        let scaled = if stride == 1 {
            i
        } else {
            self.binary("$mul", &i, &int_sig(stride, 64), (true, true), 64)
        };
        if bias == 0 {
            scaled
        } else {
            self.binary("$add", &scaled, &int_sig(bias, 64), (true, true), 64)
        }
    }

    /// The address of a memory word at a run-time index, wide enough that
    /// an index outside the memory stays outside.
    fn address(&mut self, m: &Memory, index: &Expr, stride: i64, bias: i64) -> Sig {
        let (start, step) = m.address(stride, bias);
        let i = self.expr(index, index.width, index.signed);
        if (start, step) == (0, 1) {
            return i;
        }
        let bits = |v: i64| 64 - v.unsigned_abs().leading_zeros();
        let width = (index.width + bits(step))
            .max(bits(start))
            .max(32 - m.size.leading_zeros());
        let width = (width + 2).min(64);
        let i = fit(i, width, index.signed);
        let signed = (true, true);
        let scaled = match step {
            1 => i,
            _ => self.binary("$mul", &i, &int_sig(step, width), signed, width),
        };
        match start {
            0 => scaled,
            _ => self.binary("$add", &scaled, &int_sig(start, width), signed, width),
        }
    }

    fn memory_read(&mut self, m: &Memory, address: &Sig) -> Sig {
        let n = self.fresh();
        let name = format!("$memrd{}${n}", m.name);
        let out = self.temp(&format!("{name}_DATA"), m.word);
        let mut text = format!("  cell $memrd {name}\n");
        let _ = writeln!(text, "    parameter \\MEMID {:?}", m.name);
        let params = [
            ("ABITS", address.len() as u32),
            ("WIDTH", m.word),
            ("CLK_ENABLE", 0),
            ("CLK_POLARITY", 0),
            ("TRANSPARENT", 0),
        ];
        for (k, v) in params {
            let _ = writeln!(text, "    parameter \\{k} {v}");
        }
        let unused = vec![X];
        let ports = [
            ("CLK", &unused),
            ("EN", &unused),
            ("ADDR", address),
            ("DATA", &out),
        ];
        for (p, s) in ports {
            let _ = writeln!(text, "    connect \\{p} {}", self.text(s));
        }
        text.push_str("  end\n");
        self.add_cell(&text);
        out
    }

    /// `e` evaluated in a context of `width` bits and signedness `signed`
    /// (LRM 11.8.2); exactly `width` bits.
    fn expr(&mut self, e: &Expr, width: u32, signed: bool) -> Sig {
        if width < e.width {
            let v = self.expr(e, e.width, signed);
            return fit(v, width, false);
        }
        let ctx = width;
        let own = |me: &mut Self, x: &Expr| me.expr(x, x.width, x.signed);
        use BinaryOp as Bo;
        let outer = std::mem::replace(&mut self.at, e.span);
        let v = match &e.kind {
            ExprKind::Const(v) => konst(&v.clone().with_signed(signed).resize(ctx.max(1))),
            ExprKind::Signal { signal, lsb, .. }
                if self.hier.connected.contains_key(&(self.id, *signal)) =>
            {
                let (x, width) = self.hier.connected[&(self.id, *signal)].clone();
                let v = self.value(&x, width);
                (*lsb..lsb.saturating_add(e.width))
                    .map(|i| v.get(i as usize).copied().unwrap_or(X))
                    .collect()
            }
            ExprKind::Signal { signal, lsb, .. } => match self.memories.get(signal).cloned() {
                Some(m) => {
                    let (at, _) = m.address(0, i64::from(lsb - lsb % m.word));
                    let bits = 32 - (m.size - 1).leading_zeros();
                    let word = self.memory_read(&m, &int_sig(at, bits.max(1)));
                    let from = (lsb % m.word) as usize;
                    word[from..from + e.width as usize].to_vec()
                }
                None => match self.signal_wire(*signal, e.span) {
                    Some(w) => self.read(w, *lsb, e.width),
                    None => vec![X; e.width as usize],
                },
            },
            ExprKind::Dynamic {
                signal,
                index,
                stride,
                bias,
                ..
            } => match self.memories.get(signal).cloned() {
                Some(m) => {
                    let address = self.address(&m, index, *stride, *bias);
                    self.memory_read(&m, &address)
                }
                None => match self.signal_wire(*signal, e.span) {
                    Some(w) => {
                        let whole = self.read(w, 0, self.wires[w as usize].width);
                        let off = self.offset(index, *stride, *bias);
                        self.binary("$shiftx", &whole, &off, (false, true), e.width)
                    }
                    None => vec![X; e.width as usize],
                },
            },
            ExprKind::Slice { base, lsb, .. } => {
                let v = own(self, base);
                let bit = |k: u32| v.get(k as usize).copied().unwrap_or(X);
                (0..e.width).map(|k| bit(lsb.saturating_add(k))).collect()
            }
            ExprKind::Select {
                base,
                index,
                stride,
                bias,
                ..
            } => {
                let v = own(self, base);
                let off = self.offset(index, *stride, *bias);
                self.binary("$shiftx", &v, &off, (false, true), e.width)
            }
            ExprKind::Local(name) => {
                let w = self.local(name, e.width);
                self.read(w, 0, e.width)
            }
            ExprKind::LocalBits { name, lsb, .. } => {
                let w = self.local(name, lsb.saturating_add(e.width));
                self.read(w, *lsb, e.width)
            }
            ExprKind::Unary(op, a) => match op {
                UnaryOp::Plus | UnaryOp::Neg | UnaryOp::Not => {
                    let a = self.expr(a, ctx, signed);
                    let ty = match op {
                        UnaryOp::Plus => "$pos",
                        UnaryOp::Neg => "$neg",
                        _ => "$not",
                    };
                    self.unary(ty, &a, signed, ctx)
                }
                UnaryOp::LogNot => {
                    let a = own(self, a);
                    self.unary("$logic_not", &a, false, 1)
                }
                _ => {
                    let a = own(self, a);
                    let (ty, invert) = match op {
                        UnaryOp::RedAnd => ("$reduce_and", false),
                        UnaryOp::RedNand => ("$reduce_and", true),
                        UnaryOp::RedOr => ("$reduce_or", false),
                        UnaryOp::RedNor => ("$reduce_or", true),
                        UnaryOp::RedXor => ("$reduce_xor", false),
                        _ => ("$reduce_xnor", false),
                    };
                    let r = self.unary(ty, &a, false, 1);
                    if invert {
                        self.unary("$not", &r, false, 1)
                    } else {
                        r
                    }
                }
            },
            ExprKind::Binary(op, a, b) => match op {
                Bo::Add
                | Bo::Sub
                | Bo::Mul
                | Bo::Div
                | Bo::Mod
                | Bo::And
                | Bo::Or
                | Bo::Xor
                | Bo::Xnor => {
                    let x = self.expr(a, ctx, signed);
                    let y = self.expr(b, ctx, signed);
                    let ty = match op {
                        Bo::Add => "$add",
                        Bo::Sub => "$sub",
                        Bo::Mul => "$mul",
                        Bo::Div => "$div",
                        Bo::Mod => "$mod",
                        Bo::And => "$and",
                        Bo::Or => "$or",
                        Bo::Xor => "$xor",
                        _ => "$xnor",
                    };
                    self.binary(ty, &x, &y, (signed, signed), ctx)
                }
                Bo::Pow => {
                    let mut x = self.expr(a, ctx, signed);
                    let y = own(self, b);
                    // Only an exponent below 0 needs the sign of the base,
                    // and Yosys takes operands of mixed signs as unsigned.
                    let below_zero = b.signed && y.last() != Some(&ZERO);
                    if below_zero && !signed {
                        x.push(ZERO);
                    }
                    self.binary("$pow", &x, &y, (below_zero, below_zero), ctx)
                }
                Bo::Shl | Bo::Shr | Bo::AShl | Bo::AShr => {
                    let x = self.expr(a, ctx, signed);
                    let y = own(self, b);
                    let ty = match op {
                        Bo::Shl => "$shl",
                        Bo::Shr => "$shr",
                        Bo::AShl => "$sshl",
                        _ => "$sshr",
                    };
                    self.binary(ty, &x, &y, (signed, false), ctx)
                }
                Bo::Eq | Bo::Ne | Bo::CaseEq | Bo::CaseNe | Bo::Lt | Bo::Le | Bo::Gt | Bo::Ge => {
                    let w = a.width.max(b.width);
                    let s = a.signed && b.signed;
                    let mut x = self.expr(a, w, s);
                    let mut y = self.expr(b, w, s);
                    if !s {
                        (x, y) = (trim(x), trim(y));
                    }
                    let ty = match op {
                        Bo::Eq => "$eq",
                        Bo::Ne => "$ne",
                        Bo::CaseEq => "$eqx",
                        Bo::CaseNe => "$nex",
                        Bo::Lt => "$lt",
                        Bo::Le => "$le",
                        Bo::Gt => "$gt",
                        _ => "$ge",
                    };
                    self.binary(ty, &x, &y, (s, s), 1)
                }
                Bo::WildEq | Bo::WildNe => {
                    let w = a.width.max(b.width);
                    let s = a.signed && b.signed;
                    let x = self.expr(a, w, s);
                    let y = self.expr(b, w, s);
                    let eq = *op == Bo::WildEq;
                    let ty = if eq { "$eq" } else { "$ne" };
                    // Only x and z bits are wildcards, which hardware has not.
                    let varies = !y.iter().all(|b| matches!(b, B::C(_)));
                    let keep: Vec<usize> = (0..y.len())
                        .filter(|&i| matches!(y[i], ZERO | ONE))
                        .collect();
                    let xs: Sig = keep.iter().map(|&i| x[i]).collect();
                    let ys: Sig = keep.iter().map(|&i| y[i]).collect();
                    if varies {
                        self.binary(ty, &x, &y, (s, s), 1)
                    } else if keep.is_empty() {
                        vec![if eq { ONE } else { ZERO }]
                    } else {
                        self.binary(ty, &xs, &ys, (false, false), 1)
                    }
                }
                // LRM 11.4.7: the right operand is not evaluated when the
                // left one decides the result, which ends a recursion.
                Bo::LogAnd | Bo::LogOr => {
                    let x = own(self, a);
                    let decided = match op {
                        _ if self.folding == 0 => None,
                        Bo::LogOr => x.contains(&ONE).then_some(ONE),
                        _ => x.iter().all(|&b| b == ZERO).then_some(ZERO),
                    };
                    match decided {
                        Some(bit) => vec![bit],
                        None => {
                            let y = own(self, b);
                            let ty = if *op == Bo::LogAnd {
                                "$logic_and"
                            } else {
                                "$logic_or"
                            };
                            self.binary(ty, &x, &y, (false, false), 1)
                        }
                    }
                }
                Bo::Implies => {
                    let x = self.truth(a);
                    let nx = self.unary("$not", &x, false, 1);
                    let y = self.truth(b);
                    self.binary("$or", &nx, &y, (false, false), 1)
                }
                Bo::Iff => {
                    let x = self.truth(a);
                    let y = self.truth(b);
                    self.binary("$eq", &x, &y, (false, false), 1)
                }
                _ => {
                    self.unsupported(e.span, &format!("operator '{}'", op.as_str()));
                    vec![X]
                }
            },
            ExprKind::Cond(c, a, b) => {
                let s = self.truth(c);
                // LRM 11.4.11: only the chosen operand is evaluated, which
                // ends a recursion and keeps wildcards.
                let is_const = |e: &Expr| matches!(e.kind, ExprKind::Const(_));
                let chosen = is_const(a) && is_const(b);
                match s[..] {
                    [ONE] if self.folding > 0 || chosen => self.expr(a, ctx, signed),
                    [ZERO] if self.folding > 0 || chosen => self.expr(b, ctx, signed),
                    _ => {
                        let t = self.expr(a, ctx, signed);
                        let f = self.expr(b, ctx, signed);
                        self.mux(&s, &t, &f)
                    }
                }
            }
            ExprKind::Concat(parts) => {
                let mut v = Sig::new();
                for p in parts.iter().rev() {
                    v.extend(own(self, p));
                }
                v
            }
            ExprKind::Replicate(n, x) => {
                let one = own(self, x);
                one.iter()
                    .copied()
                    .cycle()
                    .take(one.len() * *n as usize)
                    .collect()
            }
            ExprKind::Call(name, args) if name == "$signed" || name == "$unsigned" => {
                match args.first() {
                    Some(x) => own(self, x),
                    None => vec![X; e.width as usize],
                }
            }
            ExprKind::Call(name, args) if name == "$countbits" && !args.is_empty() => {
                let a = own(self, &args[0]);
                let wanted = args[1..]
                    .iter()
                    .filter_map(|c| own(self, c).first().copied());
                let wanted = wanted.collect();
                self.count_bits(&a, wanted, e.width)
            }
            ExprKind::Call(name, args) if args.len() == 1 && is_bit_function(name) => {
                let a = own(self, &args[0]);
                self.bit_function(name, &a, e.width)
            }
            ExprKind::Call(name, args) => {
                let inst = self.inst;
                match inst.functions.iter().find(|f| f.name == *name) {
                    Some(f) => self.call(f, args, e.span),
                    None => {
                        self.unsupported(e.span, &format!("call of '{name}'"));
                        vec![X; e.width as usize]
                    }
                }
            }
            ExprKind::Opaque(_) => {
                self.unsupported(e.span, "this expression");
                vec![X; e.width as usize]
            }
            _ => {
                self.unsupported(e.span, "this expression");
                vec![X; e.width as usize]
            }
        };
        self.at = outer;
        fit(v, ctx, signed)
    }

    fn count_ones(&mut self, bits: &[B], y: u32) -> Sig {
        let most = (usize::BITS - bits.len().leading_zeros()) as usize;
        let mut level: Vec<Sig> = bits.iter().map(|&b| vec![b]).collect();
        while level.len() > 1 {
            let mut next = Vec::with_capacity(level.len().div_ceil(2));
            for pair in level.chunks(2) {
                match pair {
                    [a, b] => {
                        let w = (a.len().max(b.len()) + 1).min(most) as u32;
                        next.push(self.binary("$add", a, b, (false, false), w));
                    }
                    [a] => next.push(a.clone()),
                    _ => {}
                }
            }
            level = next;
        }
        fit(level.pop().unwrap_or_default(), y, false)
    }

    /// LRM 20.9: how many bits of `a` equal one of `wanted`. None is x or z
    /// in hardware.
    fn count_bits(&mut self, a: &Sig, wanted: Vec<B>, y: u32) -> Sig {
        let n = a.len() as u32;
        let mut found: Option<Sig> = None;
        for bit in wanted {
            let equal = match bit {
                ONE => a.clone(),
                ZERO => self.unary("$not", a, false, n),
                B::C(_) => continue,
                bit => self.binary("$xnor", a, &vec![bit; a.len()], (false, false), n),
            };
            found = Some(match found {
                Some(f) => self.binary("$or", &f, &equal, (false, false), n),
                None => equal,
            });
        }
        self.count_ones(&found.unwrap_or_default(), y)
    }

    /// LRM 20.8.1 and 20.9: the system functions computed from the bits of
    /// one argument.
    fn bit_function(&mut self, name: &str, a: &Sig, y: u32) -> Sig {
        let n = a.len();
        let one_hot0 = |me: &mut Self| {
            let less = me.binary("$sub", a, &int_sig(1, n as u32), (false, false), n as u32);
            let both = me.binary("$and", a, &less, (false, false), n as u32);
            let any = me.unary("$reduce_or", &both, false, 1);
            me.unary("$logic_not", &any, false, 1)
        };
        let v = match name {
            "$countones" => return self.count_ones(a, y),
            "$onehot0" => one_hot0(self),
            "$onehot" => {
                let at_most = one_hot0(self);
                let any = self.unary("$reduce_or", a, false, 1);
                self.binary("$logic_and", &at_most, &any, (false, false), 1)
            }
            // ceil(log2(a)) counts the powers of two below `a`.
            "$clog2" => {
                let above: Sig = (0..n)
                    .map(|k| {
                        let mut power = vec![ZERO; n];
                        power[k] = ONE;
                        self.binary("$gt", a, &power, (false, false), 1)[0]
                    })
                    .collect();
                return self.count_ones(&above, y);
            }
            _ => vec![ZERO],
        };
        fit(v, y, false)
    }

    /// The value assigned to `width` target bits (LRM 10.7): evaluated at
    /// the wider of the two widths with the value's own signedness.
    fn value(&mut self, e: &Expr, width: u32) -> Sig {
        let v = self.expr(e, width.max(e.width), e.signed);
        fit(v, width, false)
    }

    fn target(&mut self, e: &Expr) -> Target {
        match &e.kind {
            ExprKind::Signal { signal, lsb, .. } => match self.signal_wire(*signal, e.span) {
                Some(wire) => Target::Bits(Place {
                    wire,
                    lsb: *lsb,
                    width: e.width,
                }),
                None => Target::None(e.width),
            },
            ExprKind::Dynamic { .. } | ExprKind::Slice { .. } | ExprKind::Select { .. } => {
                self.run_time_target(e)
            }
            ExprKind::Const(_) => Target::None(e.width),
            ExprKind::Local(name) => Target::Bits(Place {
                wire: self.local(name, e.width),
                lsb: 0,
                width: e.width,
            }),
            ExprKind::LocalBits { name, lsb, .. } => Target::Bits(Place {
                wire: self.local(name, lsb.saturating_add(e.width)),
                lsb: *lsb,
                width: e.width,
            }),
            _ => {
                self.unsupported(e.span, "this assignment target");
                Target::None(e.width)
            }
        }
    }

    fn run_time_target(&mut self, e: &Expr) -> Target {
        let Reach { root, mut steps } = reach(e);
        let (wire, lsb, width) = match &root.kind {
            ExprKind::Dynamic {
                signal,
                index,
                stride,
                bias,
                ..
            } => {
                if let Some(memory) = self.memories.get(signal).cloned() {
                    let address = self.address(&memory, index, *stride, *bias);
                    let steps = steps.iter().map(|s| self.word_step(s)).collect();
                    return Target::Word(Word {
                        memory,
                        address,
                        steps,
                        width: e.width,
                    });
                }
                let step = Step {
                    index: Some((index, *stride)),
                    bias: *bias,
                    width: root.width,
                };
                steps.insert(0, step);
                (self.signal_wire(*signal, e.span), 0, None)
            }
            ExprKind::Signal { signal, lsb, .. } => {
                let wire = self.signal_wire(*signal, e.span);
                (wire, *lsb, Some(root.width))
            }
            ExprKind::Local(name) => (Some(self.local(name, root.width)), 0, Some(root.width)),
            ExprKind::LocalBits { name, lsb, .. } => {
                let wire = self.local(name, lsb.saturating_add(root.width));
                (Some(wire), *lsb, Some(root.width))
            }
            ExprKind::Const(_) => (None, 0, None),
            _ => {
                self.unsupported(e.span, "this assignment target");
                (None, 0, None)
            }
        };
        let Some(wire) = wire else {
            return Target::None(e.width);
        };
        let total = self.wires[wire as usize].width;
        let lo = i64::from(lsb);
        let start = Window {
            label: Sig::new(),
            at: lo,
            bounds: (lo, lo + i64::from(width.unwrap_or(total))),
        };
        let limit = usize::try_from(MAX_WRITE_BITS / u64::from(total.max(1))).unwrap_or(0);
        let Some(windows) = windows(start, &steps, limit) else {
            if let [Step {
                index: Some((index, stride)),
                bias,
                width,
            }] = steps.as_slice()
            {
                let amount = self.position(index, *stride, lo + bias, true);
                return Target::Shifted(Shifted {
                    wire,
                    amount,
                    width: *width,
                });
            }
            let what = "a write at a variable position in a signal this wide";
            self.unsupported(e.span, what);
            return Target::None(e.width);
        };
        let mut select = Sig::new();
        for (index, _) in steps.iter().filter_map(|s| s.index) {
            select.extend(self.expr(index, index.width, index.signed));
        }
        let part = |w: Window| Part {
            label: w.label,
            place: Place {
                wire,
                lsb: w.bounds.0 as u32,
                width: (w.bounds.1 - w.bounds.0) as u32,
            },
            from: (w.bounds.0 - w.at) as u32,
        };
        let mut parts: Vec<Part> = windows.into_iter().map(part).collect();
        match parts.as_slice() {
            [] => return Target::None(e.width),
            [one] if select.is_empty() && one.place.width == e.width => {
                return Target::Bits(one.place)
            }
            _ => {}
        }
        // Each position has its own label, in the order of the bits.
        parts.sort_by_key(|p| (p.place.lsb, p.from));
        Target::Dynamic(Dyn {
            wire,
            select,
            parts,
            width: e.width,
        })
    }

    fn word_step(&mut self, step: &Step) -> WordStep {
        let offset = step.index.map(|(index, stride)| {
            let values = Range::of(index);
            let lowest = [values.min, values.max]
                .map(|k| step.bias.saturating_add(k.saturating_mul(stride)));
            if lowest.iter().all(|&at| at >= 0) {
                Shift::Up(self.offset(index, stride, step.bias))
            } else {
                Shift::Either(self.offset(index, -stride, -step.bias))
            }
        });
        WordStep {
            lsb: u32::try_from(step.bias).unwrap_or(0),
            offset,
            width: step.width,
        }
    }

    fn target_width(t: &Target) -> u32 {
        match t {
            Target::Bits(p) => p.width,
            Target::Dynamic(Dyn { width, .. })
            | Target::Shifted(Shifted { width, .. })
            | Target::Word(Word { width, .. })
            | Target::None(width) => *width,
        }
    }

    /// Yosys's frontend writes a memory the same way: address, data and
    /// enable take their values on the path of the assignment, and the clock
    /// rule of the process does the write.
    fn memory_write(&mut self, w: Word, value: Sig, case: &mut Case) {
        let word = w.memory.word;
        let n = self.fresh();
        let name = format!("$memwr{}${n}", w.memory.name);
        let mask = vec![ONE; value.len()];
        // Each step cuts off what is outside the value it selects from.
        let mut placed = |mut v: Sig| {
            for (i, step) in w.steps.iter().enumerate().rev() {
                let around = i.checked_sub(1).map_or(word, |i| w.steps[i].width);
                let (a, width) = (fit(v, around.max(step.width), false), around);
                v = match &step.offset {
                    Some(Shift::Up(by)) => self.binary("$shl", &a, by, (false, false), width),
                    Some(Shift::Either(by)) => self.binary("$shift", &a, by, (false, true), width),
                    None => {
                        let mut bits = vec![ZERO; step.lsb as usize];
                        bits.extend(a);
                        fit(bits, width, false)
                    }
                };
            }
            fit(v, word, false)
        };
        let (data, mask) = (placed(value), placed(mask));
        let write = MemoryWrite {
            memory: w.memory.name.clone(),
            address: self.temp(&format!("{name}_ADDR"), w.address.len() as u32),
            data: self.temp(&format!("{name}_DATA"), word),
            enable: self.temp(&format!("{name}_EN"), word),
        };
        case.actions.push((write.address.clone(), w.address));
        case.actions.push((write.data.clone(), data));
        case.actions.push((write.enable.clone(), mask));
        self.memory_writes.push(write);
    }

    fn process(&mut self, p: &Process) {
        let started = started(self.design, self.id, p);
        if started.is_empty() {
            return self.run(p);
        }
        if !can_start(self.design, self.id, &started) {
            self.unsupported(p.span, "an initial value for a register of another module");
            return;
        }
        // The modules of the signals take the values, see `Module::take_starts`.
        let mut wires = Vec::new();
        for sig in started {
            let signal = self.design[sig.instance()].signals.get(sig.index());
            let width = signal.map_or(1, total_width);
            let w = self.add_wire(format!("$start${}", self.wires.len()), width, false);
            self.wires[w as usize].hidden = true;
            wires.push((sig, w, self.hier_wires.insert(sig, w)));
        }
        self.run(p);
        for (sig, w, before) in wires {
            match before {
                Some(b) => self.hier_wires.insert(sig, b),
                None => self.hier_wires.remove(&sig),
            };
            let bits: Vec<_> = self.initial.range((w, 0)..=(w, u32::MAX)).collect();
            let bits: Vec<_> = bits.into_iter().map(|(k, v)| (*k, *v)).collect();
            for (key, value) in bits {
                self.initial.remove(&key);
                self.starts.push((sig, key.1, value));
            }
        }
    }

    /// Takes the first values that instances above give signals of this one.
    fn take_starts(&mut self) {
        let hier = self.hier;
        for &id in hier.starters.get(&self.id).into_iter().flatten() {
            let known = hier.starts.borrow().get(&id).cloned();
            let starts = known.unwrap_or_else(|| {
                let mut m = Module::new(self.design, id, self.names, hier, self.ifaces, None);
                m.build();
                let starts = Rc::new(m.starts);
                hier.starts.borrow_mut().insert(id, Rc::clone(&starts));
                starts
            });
            let own = self.id;
            for &(sig, bit, value) in starts.iter().filter(|s| s.0.instance() == own) {
                match self.signal_wire.get(sig.index()).copied().flatten() {
                    Some(w) => _ = self.initial.insert((w, bit), value),
                    None => self.unsupported(self.inst.span, "an initial value from above"),
                }
            }
        }
    }

    fn run(&mut self, p: &Process) {
        self.span = p.span;
        self.at = p.span;
        self.leave_process();
        let sync = match p.kind {
            ProcessKind::Continuous => {
                self.continuous(&p.body, p.span);
                return;
            }
            ProcessKind::Final => return,
            ProcessKind::Initial => Sync::Init,
            _ => {
                let edges: Vec<_> = p
                    .events
                    .iter()
                    .filter(|e| matches!(e.edge, Edge::Pos | Edge::Neg | Edge::Both))
                    .collect();
                if edges.is_empty() {
                    Sync::Always
                } else if edges.len() == p.events.len() {
                    if edges.iter().any(|e| e.edge == Edge::Both) || several_clocks(p) {
                        self.unsupported(p.span, "a register with more than one clock edge");
                        return;
                    }
                    Sync::Edges(self.edge_rules(p))
                } else {
                    self.unsupported(p.span, "a process sensitive to both edges and levels");
                    return;
                }
            }
        };
        self.clocked = matches!(sync, Sync::Edges(_));
        // Yosys takes initial values only as constants.
        let constant = usize::from(matches!(sync, Sync::Init));
        self.folding += constant;
        let mut root = Case::default();
        let reset = match &sync {
            Sync::Edges(rules) if rules.len() > 1 => one_reset(&p.body, &p.events),
            _ => None,
        };
        match reset {
            Some((cond, on, off)) => {
                let sel = self.condition(cond);
                let branches = vec![
                    (vec![vec![ONE]], Body::All(on)),
                    (Vec::new(), Body::All(off)),
                ];
                self.switch(sel, branches, &[], &mut root);
            }
            None => self.stmt(&p.body, &mut root),
        }
        self.folding -= constant;
        let idle = self.memory_writes.iter().flat_map(|w| {
            [
                (w.address.clone(), vec![X; w.address.len()]),
                (w.data.clone(), vec![X; w.data.len()]),
                (w.enable.clone(), vec![ZERO; w.enable.len()]),
            ]
        });
        root.actions.splice(0..0, idle);
        let local_wires: BTreeSet<u32> = self.locals.values().copied().collect();
        let mut targets: Vec<(u32, Vec<u32>)> = self
            .assigned
            .iter()
            .filter(|(w, _)| !local_wires.contains(w))
            .map(|(&w, marks)| {
                let bits = (0..marks.len() as u32)
                    .filter(|&k| marks[k as usize])
                    .collect();
                (w, bits)
            })
            .collect();
        targets.sort_unstable();
        // Only the bits the process assigns are updated, as in Yosys's own
        // frontend: other bits may belong to other processes.
        let mut updates = Vec::new();
        for (t, bits) in targets {
            let value = match self.nba.get(&t).or_else(|| self.blk.get(&t)) {
                Some(_) => self.current(t, self.nba.contains_key(&t)),
                None => continue,
            };
            let dst: Sig = bits.iter().map(|&k| B::W(t, k)).collect();
            let src: Sig = bits
                .iter()
                .map(|&k| value.get(k as usize).copied().unwrap_or(X))
                .collect();
            if let Sync::Init = sync {
                if src.iter().all(|b| matches!(b, B::C(_))) {
                    self.initial.extend(bits.iter().map(|&k| (t, k)).zip(src));
                } else if self.is_read(t) {
                    self.unsupported(p.span, "an initial value that is not constant");
                }
                continue;
            }
            self.driven.extend(bits.iter().map(|&k| (t, k)));
            let name = format!("$0{}", self.wires[t as usize].name);
            let tmp = self.temp(&name, dst.len() as u32);
            root.actions.push((tmp.clone(), src));
            updates.push((dst, tmp));
        }
        if !matches!(sync, Sync::Init) {
            self.write_process(&root, &updates, &sync);
        }
        // Continuous assignments and port connections that follow read the
        // variables, not the values inside this process.
        self.leave_process();
    }

    /// The edges of a process. Yosys takes one signal for each reset, so
    /// edges that one condition tests, as in `!a || !b`, become the edge of
    /// that condition.
    fn edge_rules(&mut self, p: &Process) -> Vec<(&'static str, Sig)> {
        let edges: Vec<Option<Level>> = p.events.iter().map(edge_level).collect();
        let mut conditions = Vec::new();
        if edges.len() > 2 {
            first_conditions(&p.body, &mut |c| conditions.push(c));
        }
        let mut combined = 0;
        for cond in conditions {
            let Some(levels) = reset_levels(cond) else {
                continue;
            };
            let new = |l: &Level| !self.resets.iter().any(|r| r.levels.contains(l));
            let edge = |l: &Level| edges.contains(&Some(*l));
            if levels.iter().all(|l| edge(l) && new(l)) && combined + levels.len() < edges.len() {
                combined += levels.len();
                let on = self.truth(cond);
                self.resets.push(Reset { levels, on });
            }
        }
        let mut rules: Vec<(&'static str, Sig)> = Vec::new();
        for (ev, level) in p.events.iter().zip(edges) {
            let reset = level.and_then(|l| self.resets.iter().find(|r| r.levels.contains(&l)));
            let rule = match reset {
                Some(r) => ("posedge", r.on.clone()),
                None if ev.edge == Edge::Neg => ("negedge", self.truth(&ev.expr)),
                None => ("posedge", self.truth(&ev.expr)),
            };
            if !rules.contains(&rule) {
                rules.push(rule);
            }
        }
        rules
    }

    fn condition(&mut self, cond: &Expr) -> Sig {
        if !self.resets.is_empty() {
            if let Some(levels) = reset_levels(cond) {
                if let Some(r) = self.resets.iter().find(|r| r.levels == levels) {
                    return r.on.clone();
                }
            }
        }
        self.truth(cond)
    }

    fn leave_process(&mut self) {
        self.resets.clear();
        self.blk.clear();
        self.nba.clear();
        self.locals.clear();
        self.assigned.clear();
        self.memory_writes.clear();
    }

    fn write_process(&mut self, root: &Case, updates: &[(Sig, Sig)], sync: &Sync) {
        let n = self.fresh();
        let mut text = self.marks(&[], self.span);
        let _ = writeln!(text, "  process $proc${n}");
        self.case_text(root, 2, &mut text);
        let rule = |text: &mut String, head: String| {
            let _ = writeln!(text, "    {head}");
            for (dst, src) in updates {
                let _ = writeln!(text, "      update {} {}", self.text(dst), self.text(src));
            }
            if matches!(sync, Sync::Edges(_)) {
                self.memory_write_text(text);
            }
        };
        match sync {
            Sync::Always => rule(&mut text, "sync always".into()),
            Sync::Init => rule(&mut text, "sync init".into()),
            Sync::Edges(rules) => {
                for (kind, bit) in rules {
                    let head = format!("sync {kind} {}", self.text(bit));
                    rule(&mut text, head);
                }
            }
        }
        text.push_str("  end\n");
        self.procs.push_str(&text);
    }

    /// The last operand of `memwr` has a bit for every earlier write of the
    /// rule, set when this one wins over it: the later of two nonblocking
    /// assignments does (LRM 10.4.2).
    fn memory_write_text(&self, text: &mut String) {
        for (k, w) in self.memory_writes.iter().enumerate() {
            let earlier = self.memory_writes[..k].iter().rev();
            let wins: String = earlier
                .map(|e| if e.memory == w.memory { '1' } else { '0' })
                .collect();
            let wins = if k == 0 { "x" } else { &wins };
            let _ = writeln!(
                text,
                "      memwr {} {} {} {} {k}'{wins}",
                w.memory,
                self.text(&w.address),
                self.text(&w.data),
                self.text(&w.enable),
            );
        }
    }

    /// A user function call, inlined as a combinational process that drives
    /// a fresh result wire. Calls with the same arguments share it.
    fn call(&mut self, f: &Function, args: &[Expr], span: Span) -> Sig {
        self.call_parts(f, args, span).0
    }

    /// The result of a call and the values its output and inout arguments
    /// end with, in the order of the arguments.
    fn call_parts(&mut self, f: &Function, args: &[Expr], span: Span) -> (Sig, Vec<Sig>) {
        let depth = self.inlining.iter().filter(|n| **n == f.name).count();
        let (calls, statements) = self.expanded;
        let fits = depth < MAX_RECURSION && calls < MAX_CALLS && statements < MAX_CALLED;
        self.abandoned &= !self.inlining.is_empty();
        if !self.abandoned && (args.len() != f.args.len() || !fits) {
            self.unsupported(span, &format!("call of '{}'", f.name));
            self.abandoned = true;
        }
        if self.abandoned {
            let outs = f.args.iter().filter(|a| a.direction != Direction::In);
            let outs = outs.map(|a| vec![X; a.width as usize]).collect();
            return (vec![X; f.width as usize], outs);
        }
        let recursive = f.task || self.is_recursive(f);
        let values: Vec<Sig> = f
            .args
            .iter()
            .zip(args)
            .map(|(a, x)| self.value(x, a.width))
            .collect();
        // What the calling process has assigned so far to signals that the
        // function reads by name.
        let mut seen: Vec<(u32, Rc<Sig>)> = Vec::new();
        for &s in self.read_by(f).iter() {
            if s.instance() != self.id {
                continue;
            }
            let wire = self.signal_wire.get(s.index()).copied().flatten();
            let now = wire.and_then(|w| Some((w, self.blk.get(&w)?.clone())));
            seen.extend(now);
        }
        let key = FunctionCall {
            name: format!("{}.{}", self.inst.path, f.name),
            args: values.clone(),
            seen: seen.clone(),
        };
        if let Some(r) = self.calls.get(&key) {
            return r.clone();
        }
        let saved = (
            std::mem::replace(&mut self.blk, seen.into_iter().collect()),
            std::mem::take(&mut self.nba),
            std::mem::take(&mut self.locals),
            std::mem::take(&mut self.chains),
            std::mem::take(&mut self.assigned),
            self.span,
            self.func.take(),
        );
        self.expanded.0 += 1;
        let n = self.fresh();
        let mut outputs = Vec::new();
        for (a, v) in f.args.iter().zip(values) {
            let w = self.add_wire(format!("$fn{n}\\{}", a.name), a.width, a.signed);
            self.locals.insert(a.name.clone(), w);
            match a.direction {
                Direction::In => {
                    self.connects.push((self.bits(w), v.clone()));
                    if recursive {
                        // The argument's own bits, so constant ones decide
                        // branches.
                        self.blk.insert(w, Rc::new(v));
                    }
                }
                Direction::Out => {
                    self.blk.insert(w, Rc::new(vec![X; a.width as usize]));
                    outputs.push(w);
                }
                _ => {
                    self.blk.insert(w, Rc::new(v));
                    outputs.push(w);
                }
            }
        }
        let result = self.add_wire(format!("$fn{n}\\{}", f.result), f.width, f.signed);
        let done = self.add_wire(format!("$fn{n}\\$done"), 1, false);
        self.locals.insert(f.result.clone(), result);
        self.blk.insert(result, Rc::new(vec![X; f.width as usize]));
        self.blk.insert(done, Rc::new(vec![ZERO]));
        self.func = Some(Func {
            result,
            done,
            width: f.width,
        });
        self.span = f.span;
        self.inlining.push(f.name.clone());
        self.folding += usize::from(recursive);
        let mut root = Case::default();
        self.stmt(&f.body, &mut root);
        self.folding -= usize::from(recursive);
        self.inlining.pop();
        let mut updates = Vec::new();
        for w in std::iter::once(result).chain(outputs.iter().copied()) {
            let value = self.current(w, false);
            let name = format!("$0{}", self.wires[w as usize].name);
            let tmp = self.temp(&name, self.wires[w as usize].width);
            root.actions.push((tmp.clone(), value));
            updates.push((self.bits(w), tmp));
        }
        self.write_process(&root, &updates, &Sync::Always);
        (
            self.blk,
            self.nba,
            self.locals,
            self.chains,
            self.assigned,
            self.span,
            self.func,
        ) = saved;
        let out = (
            self.bits(result),
            outputs.iter().map(|&w| self.bits(w)).collect::<Vec<Sig>>(),
        );
        self.calls.insert(key, out.clone());
        out
    }

    /// A call of a task kept in the IR: its output and inout arguments are
    /// assigned what the body leaves in them.
    fn task_call(&mut self, f: &Function, args: &[Expr], case: &mut Case) {
        let (_, outs) = self.call_parts(f, args, self.span);
        let targets = f
            .args
            .iter()
            .zip(args)
            .filter(|(a, _)| a.direction != Direction::In);
        for ((_, x), value) in targets.zip(outs) {
            match self.target(x) {
                Target::Bits(p) => self.put(p, value, true),
                Target::Dynamic(d) => self.dynamic_write(d, value, true, case),
                Target::Shifted(t) => self.shifted_write(t, value, true),
                Target::Word(w) => self.memory_write(w, value, case),
                Target::None(_) => {}
            }
        }
    }

    /// Whether `f` calls itself, directly or through other functions.
    fn is_recursive(&self, f: &Function) -> bool {
        let mut called: Vec<&str> = Vec::new();
        let mut next = 0;
        let mut body = Some(&f.body);
        while let Some(b) = body {
            let mut names = Vec::new();
            stmt_exprs(b, &mut |e| {
                if let ExprKind::Call(name, _) = &e.kind {
                    names.push(name.clone());
                }
            });
            for name in names {
                if name == f.name {
                    return true;
                }
                if let Some(g) = self.inst.functions.iter().find(|g| g.name == name) {
                    if !called.contains(&g.name.as_str()) {
                        called.push(&g.name);
                    }
                }
            }
            body = called.get(next).and_then(|n| {
                let g = self.inst.functions.iter().find(|g| g.name == *n)?;
                Some(&g.body)
            });
            next += 1;
        }
        false
    }

    /// The signals that a function reads by name, also through the functions
    /// it calls.
    fn read_by(&mut self, f: &Function) -> Rc<Vec<SignalId>> {
        let key = format!("{}.{}", self.inst.path, f.name);
        if let Some(found) = self.function_reads.get(&key) {
            return Rc::clone(found);
        }
        let mut called = vec![f.name.clone()];
        let mut found = BTreeSet::new();
        let mut next = 0;
        while let Some(name) = called.get(next).cloned() {
            next += 1;
            let Some(f) = self.inst.functions.iter().find(|f| f.name == name) else {
                continue;
            };
            stmt_exprs(&f.body, &mut |e| match &e.kind {
                ExprKind::Signal { signal, .. } | ExprKind::Dynamic { signal, .. } => {
                    found.insert(*signal);
                }
                ExprKind::Call(name, _) if !called.contains(name) => called.push(name.clone()),
                _ => {}
            });
        }
        let found: Rc<Vec<SignalId>> = Rc::new(found.into_iter().collect());
        self.function_reads.insert(key, Rc::clone(&found));
        found
    }

    fn case_text(&self, c: &Case, depth: usize, out: &mut String) {
        // Deeper lines would make the text of a long chain quadratic.
        const MAX_INDENT: usize = 64;
        let pad = "  ".repeat(depth.min(MAX_INDENT));
        for (dst, src) in &c.actions {
            let _ = writeln!(out, "{pad}assign {} {}", self.text(dst), self.text(src));
        }
        for sw in &c.switches {
            for a in sw.attrs {
                let _ = writeln!(out, "{pad}attribute \\{a} 1");
            }
            let _ = writeln!(out, "{pad}switch {}", self.text(&sw.sel));
            for case in &sw.cases {
                let labels: Vec<String> = case.compare.iter().map(|s| self.text(s)).collect();
                let _ = writeln!(out, "{pad}  case {}", labels.join(" , "));
                self.case_text(case, depth + 2, out);
            }
            let _ = writeln!(out, "{pad}end");
        }
    }

    fn continuous(&mut self, s: &Stmt, span: Span) {
        match s {
            Stmt::Assign { lhs, rhs, .. } => {
                let targets: Vec<Target> = lhs.iter().map(|e| self.target(e)).collect();
                let width: u32 = targets.iter().map(Self::target_width).sum();
                let value = self.value(rhs, width);
                let mut at = width as usize;
                for t in targets {
                    let w = Self::target_width(&t) as usize;
                    at -= w;
                    let part: Sig = value[at..at + w].to_vec();
                    match t {
                        Target::Bits(p) => {
                            let dst: Sig =
                                (p.lsb..p.lsb + p.width).map(|i| B::W(p.wire, i)).collect();
                            if self.wired.contains_key(&p.wire)
                                && self.releases.passes_z(self.design, rhs)
                            {
                                self.joined.push((p.wire, span, "a net that can be z", 0));
                            }
                            self.drive(dst, part);
                        }
                        Target::Dynamic(_) | Target::Shifted(_) | Target::Word(_) => {
                            self.unsupported(span, "a continuous assignment to a variable select")
                        }
                        Target::None(_) => {}
                    }
                }
            }
            Stmt::Block(v) => {
                for s in v {
                    self.continuous(s, span);
                }
            }
            Stmt::Null => {}
            _ => self.unsupported(span, "this continuous assignment"),
        }
    }

    fn current(&self, wire: u32, nba: bool) -> Sig {
        let map = if nba { &self.nba } else { &self.blk };
        let mut v = map.get(&wire).map(|v| v.to_vec()).unwrap_or_default();
        let width = self.wires[wire as usize].width;
        v.extend((v.len() as u32..width).map(|i| B::W(wire, i)));
        v
    }

    fn put(&mut self, p: Place, value: Sig, blocking: bool) {
        let map = if blocking {
            &mut self.blk
        } else {
            &mut self.nba
        };
        let cur = Rc::make_mut(map.entry(p.wire).or_default());
        let width = self.wires[p.wire as usize].width;
        cur.extend((cur.len() as u32..width).map(|i| B::W(p.wire, i)));
        let marks = self.assigned.entry(p.wire).or_default();
        for (k, b) in value.into_iter().enumerate() {
            let at = p.lsb as usize + k;
            if let Some(slot) = cur.get_mut(at) {
                *slot = b;
                if marks.len() <= at {
                    marks.resize(at + 1, false);
                }
                marks[at] = true;
            }
        }
    }

    /// Gives x to all that `s` assigns.
    fn undefine_target(&mut self, mut e: &Expr, blocking: bool) {
        while let ExprKind::Slice { base, .. } | ExprKind::Select { base, .. } = &e.kind {
            e = base;
        }
        let place = match &e.kind {
            ExprKind::Dynamic { signal, .. } => {
                let wire = self.signal_wire(*signal, e.span);
                wire.map(|wire| Place {
                    wire,
                    lsb: 0,
                    width: self.wires[wire as usize].width,
                })
            }
            _ => match self.target(e) {
                Target::Bits(p) => Some(p),
                _ => None,
            },
        };
        if let Some(p) = place {
            let unknown = vec![X; p.width as usize];
            self.put(p, unknown, blocking);
        }
    }

    /// The arguments of a call of task `name` that it assigns.
    fn task_outputs<'e>(&self, name: &str, args: &'e [Expr]) -> Vec<&'e Expr> {
        let mut functions = self.inst.functions.iter();
        let task = functions.find(|f| f.task && f.name == name);
        let formals = task.into_iter().flat_map(|f| &f.args);
        let outputs = formals
            .zip(args)
            .filter(|(f, _)| f.direction != Direction::In);
        outputs.map(|(_, x)| x).collect()
    }

    fn undefine(&mut self, s: &Stmt) {
        match s {
            Stmt::Assign { lhs, blocking, .. } => {
                lhs.iter().for_each(|e| self.undefine_target(e, *blocking));
            }
            Stmt::Call(name, args) => {
                for e in self.task_outputs(name, args) {
                    self.undefine_target(e, true);
                }
            }
            Stmt::If {
                then_branch,
                else_branch,
                ..
            } => {
                self.undefine(then_branch);
                if let Some(s) = else_branch {
                    self.undefine(s);
                }
            }
            Stmt::Case { items, default, .. } => {
                for i in items {
                    self.undefine(&i.body);
                }
                if let Some(s) = default {
                    self.undefine(s);
                }
            }
            Stmt::Block(v) => v.iter().for_each(|s| self.undefine(s)),
            Stmt::Loop { body, .. } => self.undefine(body),
            _ => {}
        }
    }

    fn stmt(&mut self, s: &Stmt, case: &mut Case) {
        self.expanded.1 += usize::from(!self.inlining.is_empty());
        match s {
            Stmt::Assign {
                lhs, rhs, blocking, ..
            } => {
                let targets: Vec<Target> = lhs.iter().map(|e| self.target(e)).collect();
                let width: u32 = targets.iter().map(Self::target_width).sum();
                let value = self.value(rhs, width);
                let mut at = width as usize;
                for t in targets {
                    let w = Self::target_width(&t) as usize;
                    at -= w;
                    let part: Sig = value[at..at + w].to_vec();
                    match t {
                        Target::Bits(p) => self.put(p, part, *blocking),
                        Target::Dynamic(d) => self.dynamic_write(d, part, *blocking, case),
                        Target::Shifted(t) => self.shifted_write(t, part, *blocking),
                        Target::Word(w) => self.memory_write(w, part, case),
                        Target::None(_) => {}
                    }
                }
            }
            Stmt::If { .. } => self.if_chain(s, false, case),
            Stmt::Case {
                selector,
                items,
                default,
                kind,
                full,
                parallel,
                ..
            } => {
                let labels = items.iter().flat_map(|i| i.labels.iter());
                let width = labels
                    .clone()
                    .map(|l| l.width)
                    .fold(selector.width, u32::max);
                let signed = selector.signed && labels.clone().all(|l| l.signed);
                let covered = || {
                    let labels: Vec<&Expr> = labels.clone().collect();
                    default.is_none() && covers_all(selector, &labels, *kind)
                };
                let full = *full || covered();
                let sel = self.expr(selector, width, signed);
                let null = Stmt::Null;
                let mut branches = Vec::new();
                for item in items {
                    let mut compare = Vec::new();
                    for l in &item.labels {
                        let mut v = self.expr(l, width, signed);
                        if v.iter().all(|b| matches!(b, B::C(_))) {
                            for b in &mut v {
                                let wild = matches!(
                                    (kind, *b),
                                    (CaseKind::Casez, B::C(b'z'))
                                        | (CaseKind::Casex | CaseKind::Inside, B::C(b'x' | b'z'))
                                );
                                if wild {
                                    *b = B::C(b'-');
                                }
                            }
                        }
                        // LRM 12.5.1: the wildcards of a constant selector.
                        for (b, s) in v.iter_mut().zip(&sel) {
                            let wild = matches!(
                                (kind, *s),
                                (CaseKind::Casez, B::C(b'z'))
                                    | (CaseKind::Casex, B::C(b'x' | b'z'))
                            );
                            if wild {
                                *b = B::C(b'-');
                            }
                        }
                        compare.push(v);
                    }
                    branches.push((compare, Body::Stmt(&item.body)));
                }
                if let Some(taken) = constant_case(&sel, &branches) {
                    match branches.into_iter().nth(taken) {
                        Some((_, Body::Stmt(s))) => self.stmt(s, case),
                        _ => {
                            let d = default.as_deref().unwrap_or(&null);
                            self.stmt(d, case);
                        }
                    }
                    return;
                }
                let rest = match default.as_deref() {
                    Some(d) => Body::Stmt(d),
                    None if full => Body::Undefined,
                    None => Body::Stmt(&null),
                };
                branches.push((Vec::new(), rest));
                let attrs: &[&str] = match (full, *parallel) {
                    (true, true) => &["full_case", "parallel_case"],
                    (true, false) => &["full_case"],
                    (false, true) => &["parallel_case"],
                    (false, false) => &[],
                };
                self.switch(sel, branches, attrs, case);
            }
            Stmt::Block(v) => {
                let null = Stmt::Null;
                for s in v {
                    // After a `return` on some paths, the rest runs only where
                    // the function has not returned.
                    let done = self.func.map(|f| self.current(f.done, false));
                    match done.as_deref() {
                        Some([ONE]) => break,
                        Some([ZERO]) | None => self.stmt(s, case),
                        Some(_) => {
                            let branches = vec![
                                (vec![vec![ZERO]], Body::Stmt(s)),
                                (Vec::new(), Body::Stmt(&null)),
                            ];
                            let sel = done.unwrap_or_default();
                            self.switch(sel, branches, &[], case);
                        }
                    }
                }
            }
            Stmt::Return(value) => {
                if let Some(f) = self.func {
                    if let Some(e) = value {
                        let v = self.value(e, f.width);
                        let place = Place {
                            wire: f.result,
                            lsb: 0,
                            width: f.width,
                        };
                        self.put(place, v, true);
                    }
                    self.blk.insert(f.done, Rc::new(vec![ONE]));
                }
            }
            Stmt::Call(name, _) if name.starts_with("$readmem") => {
                self.unsupported(self.span, "memory contents from a file");
            }
            Stmt::Call(name, _) if name.starts_with('$') => {}
            Stmt::Null => {}
            Stmt::Loop { body, span, .. } => {
                self.unsupported(*span, "a loop that does not unroll");
                self.undefine(body);
            }
            Stmt::Call(name, _) if name == "disable" => {
                self.unsupported(self.span, "a disable that does not end a block around it");
            }
            Stmt::Call(name, args) => {
                let inst = self.inst;
                match inst.functions.iter().find(|f| f.task && f.name == *name) {
                    Some(f) => self.task_call(f, args, case),
                    None => {
                        let span = args.first().map_or(self.span, |a| a.span);
                        self.unsupported(span, &format!("call of '{name}'"));
                    }
                }
            }
            _ => self.unsupported(self.span, "this statement"),
        }
    }

    /// An `if` with the ones in its `else` branches; with `full` one of the
    /// conditions holds.
    fn if_chain(&mut self, s: &Stmt, full: bool, case: &mut Case) {
        let Stmt::If {
            cond,
            then_branch,
            else_branch,
            qualifier,
            ..
        } = s
        else {
            return self.stmt(s, case);
        };
        let full = full || (!self.clocked && declared_full(*qualifier, else_branch.as_deref()));
        let null = Stmt::Null;
        let sel = self.condition(cond);
        match sel.as_slice() {
            [ONE] => return self.stmt(then_branch, case),
            [ZERO] => return self.if_chain(else_branch.as_deref().unwrap_or(&null), full, case),
            _ => {}
        }
        let els = match else_branch.as_deref() {
            Some(s) if full => Body::Chain(s),
            Some(s) => Body::Stmt(s),
            None if full => Body::Undefined,
            None => Body::Stmt(&null),
        };
        let branches = vec![
            (vec![vec![ONE]], Body::Stmt(then_branch)),
            (Vec::new(), els),
        ];
        let links = self.open_chain(then_branch, else_branch.as_deref());
        self.switch(sel, branches, &[], case);
        for link in links {
            self.chains.remove(&link);
        }
    }

    /// Finds once what each `else if` after `then` and those behind it write.
    /// The keys are valid while the chain is borrowed.
    fn open_chain(&mut self, then: &Stmt, els: Option<&Stmt>) -> Vec<*const Stmt> {
        let mut rest = els.filter(|e| !self.chains.contains_key(&std::ptr::from_ref(*e)));
        if !matches!(rest, Some(Stmt::If { .. })) {
            return Vec::new();
        }
        // Locals get their wires in the order of the source.
        self.written_stmt(then, &mut Writes::new());
        let mut links = Vec::new();
        while let Some(
            s @ Stmt::If {
                then_branch,
                else_branch,
                ..
            },
        ) = rest
        {
            let mut own = Writes::new();
            self.written_stmt(then_branch, &mut own);
            links.push((std::ptr::from_ref(s), own));
            rest = else_branch.as_deref();
        }
        let mut all = Writes::new();
        if let Some(last) = rest {
            self.written_stmt(last, &mut all);
        }
        let mut all = Rc::new(all);
        for (link, own) in links.iter_mut().rev() {
            if !own.is_subset(&all) {
                own.extend(all.iter());
                all = Rc::new(std::mem::take(own));
            }
            self.chains.insert(*link, Rc::clone(&all));
        }
        links.into_iter().map(|(link, _)| link).collect()
    }

    /// `stride * index + bias` as a signed value, negated with `negate`.
    fn position(&mut self, index: &Expr, stride: i64, bias: i64, negate: bool) -> Sig {
        let w = index.width.saturating_add(66);
        let mut idx = self.expr(index, index.width, index.signed);
        let fill = match idx.last() {
            Some(&top) if index.signed => top,
            _ => ZERO,
        };
        idx.resize(w as usize, fill);
        let (stride, bias) = if negate {
            (-stride, -bias)
        } else {
            (stride, bias)
        };
        let scaled = match stride {
            1 => idx,
            _ => self.binary("$mul", &idx, &int_sig(stride, w), (true, true), w),
        };
        self.binary("$add", &scaled, &int_sig(bias, w), (true, true), w)
    }

    /// The whole wire with `value` put in at the run-time position: the
    /// other bits keep their value, as a mask moved to that position says.
    fn shifted_write(&mut self, t: Shifted, value: Sig, blocking: bool) {
        let total = self.wires[t.wire as usize].width;
        let shift = |me: &mut Self, a: &Sig| {
            let params = [
                ("A_SIGNED", 0),
                ("B_SIGNED", 1),
                ("A_WIDTH", total),
                ("B_WIDTH", t.amount.len() as u32),
                ("Y_WIDTH", total),
            ];
            me.cell("$shift", &params, &[("A", a), ("B", &t.amount)], total)
        };
        let mut data = value;
        data.resize(total as usize, ZERO);
        let mut mask = vec![ONE; (t.width.min(total)) as usize];
        mask.resize(total as usize, ZERO);
        let data = shift(self, &data);
        let mask = shift(self, &mask);
        let keep = self.unary("$not", &mask, false, total);
        let cur = self.current(t.wire, !blocking);
        let kept = self.binary("$and", &cur, &keep, (false, false), total);
        let new = self.binary("$or", &kept, &data, (false, false), total);
        let place = Place {
            wire: t.wire,
            lsb: 0,
            width: total,
        };
        self.put(place, new, blocking);
    }

    /// A write at a run-time position: one case per position the indexes can
    /// select, each writing its slice.
    fn dynamic_write(&mut self, d: Dyn, value: Sig, blocking: bool, case: &mut Case) {
        let mut branches = Vec::new();
        for p in d.parts {
            let from = p.from as usize;
            let part = value[from..from + p.place.width as usize].to_vec();
            branches.push((vec![p.label], Body::Write(p.place, part, blocking)));
        }
        let nothing = Place {
            wire: d.wire,
            lsb: 0,
            width: 0,
        };
        branches.push((Vec::new(), Body::Write(nothing, Sig::new(), blocking)));
        self.switch(d.select, branches, &[], case);
    }

    fn written(&mut self, body: &Body, out: &mut Writes) {
        match body {
            Body::Write(p, _, blocking) => {
                if p.width > 0 {
                    out.insert((p.wire, !*blocking));
                }
            }
            Body::Stmt(s) | Body::Chain(s) => self.written_stmt(s, out),
            Body::All(v) => v.iter().for_each(|s| self.written_stmt(s, out)),
            Body::Undefined => {}
        }
    }

    /// The wire that a target is in.
    fn target_wire(&mut self, e: &Expr) -> Option<u32> {
        let root = reach(e).root;
        match &root.kind {
            ExprKind::Signal { signal, .. } | ExprKind::Dynamic { signal, .. } => {
                match signal.instance() == self.id {
                    true => self.signal_wire.get(signal.index()).copied().flatten(),
                    false => self.outside_wire(*signal),
                }
            }
            ExprKind::Local(name) => Some(self.local(name, root.width)),
            ExprKind::LocalBits { name, lsb, .. } => {
                Some(self.local(name, lsb.saturating_add(root.width)))
            }
            _ => None,
        }
    }

    fn written_stmt(&mut self, s: &Stmt, out: &mut Writes) {
        if let Some(known) = self.chains.get(&std::ptr::from_ref(s)) {
            return out.extend(known.iter());
        }
        match s {
            Stmt::Assign { lhs, blocking, .. } => {
                let wires = lhs.iter().filter_map(|e| self.target_wire(e));
                out.extend(wires.map(|w| (w, !*blocking)));
            }
            Stmt::Call(name, args) => {
                let outputs = self.task_outputs(name, args);
                let wires = outputs.into_iter().filter_map(|e| self.target_wire(e));
                out.extend(wires.map(|w| (w, false)));
            }
            Stmt::Loop { body, .. } => self.written_stmt(body, out),
            Stmt::If {
                then_branch,
                else_branch,
                ..
            } => {
                self.written_stmt(then_branch, out);
                if let Some(e) = else_branch {
                    self.written_stmt(e, out);
                }
            }
            Stmt::Case { items, default, .. } => {
                for i in items {
                    self.written_stmt(&i.body, out);
                }
                if let Some(d) = default {
                    self.written_stmt(d, out);
                }
            }
            Stmt::Block(v) => {
                for s in v {
                    self.written_stmt(s, out);
                }
            }
            Stmt::Return(_) => {
                if let Some(f) = self.func {
                    out.insert((f.result, false));
                    out.insert((f.done, false));
                }
            }
            _ => {}
        }
    }

    /// One RTLIL switch. Each variable written in some branch gets a fresh
    /// wire for the bits that change, which every branch assigns, so later
    /// statements and the root case read the value the switch leaves behind.
    fn switch(
        &mut self,
        sel: Sig,
        branches: Vec<(Vec<Sig>, Body)>,
        attrs: &'static [&'static str],
        case: &mut Case,
    ) {
        let mut written = BTreeSet::new();
        for (_, b) in &branches {
            self.written(b, &mut written);
        }
        let mut temps = Vec::new();
        for &(wire, nba) in &written {
            let n = self.fresh();
            let name = format!("${n}{}", self.wires[wire as usize].name);
            let width = self.wires[wire as usize].width;
            temps.push((wire, nba, self.add_wire(name, width, false)));
        }
        // As Yosys's own frontend does: each temporary takes the value from
        // before the switch in the enclosing case, and a branch assigns only
        // the bits it changes, so unchanged bits stay out of the mux trees.
        let pre: Vec<Sig> = temps
            .iter()
            .map(|(wire, nba, _)| self.current(*wire, *nba))
            .collect();
        let pre_blk = self.blk.clone();
        let pre_nba = self.nba.clone();
        let mut sw = Switch {
            attrs,
            sel,
            cases: Vec::new(),
        };
        let mut changed: Vec<Vec<bool>> = pre.iter().map(|v| vec![false; v.len()]).collect();
        let mut writes = Vec::new();
        for (compare, body) in branches {
            self.blk = pre_blk.clone();
            self.nba = pre_nba.clone();
            let mut c = Case {
                compare,
                ..Case::default()
            };
            let undefined = matches!(body, Body::Undefined);
            match body {
                Body::Stmt(s) => self.stmt(s, &mut c),
                Body::All(v) => v.into_iter().for_each(|s| self.stmt(s, &mut c)),
                Body::Chain(s) => self.if_chain(s, true, &mut c),
                Body::Write(p, v, blocking) => {
                    if p.width > 0 {
                        self.put(p, v, blocking);
                    }
                }
                Body::Undefined => {}
            }
            for (i, (wire, nba, _)) in temps.iter().enumerate() {
                let (now, before) = match nba {
                    true => (self.nba.get(wire), pre_nba.get(wire)),
                    false => (self.blk.get(wire), pre_blk.get(wire)),
                };
                let same = now.is_none_or(|v| before.is_some_and(|b| Rc::ptr_eq(v, b)));
                if same && !undefined {
                    continue;
                }
                let end = self.current(*wire, *nba);
                let mask = &mut changed[i];
                let mut dst = Vec::new();
                let mut src = Sig::new();
                for (k, (&e, &b)) in end.iter().zip(&pre[i]).enumerate() {
                    let value = if undefined {
                        mask[k].then_some(X)
                    } else {
                        mask[k] |= e != b;
                        (e != b).then_some(e)
                    };
                    if let Some(v) = value {
                        dst.push(k);
                        src.push(v);
                    }
                }
                if !dst.is_empty() {
                    writes.push((sw.cases.len(), i, dst, src));
                }
            }
            sw.cases.push(c);
        }
        self.blk = pre_blk;
        self.nba = pre_nba;
        // A bit no branch changes keeps its value from before the switch, so
        // an enclosing switch sees it unchanged and leaves it out of its mux
        // too: under a `parallel_case` overlap it keeps its value instead of
        // becoming x.
        let mut starts = Vec::new();
        for (((wire, nba, tmp), mut value), mask) in temps.iter().zip(pre).zip(&changed) {
            let first = mask.iter().position(|b| *b).unwrap_or(0);
            let end = mask.iter().rposition(|b| *b).map_or(mask.len(), |k| k + 1);
            self.wires[*tmp as usize].width = (end - first) as u32;
            let before = value[first..end].to_vec();
            case.actions.push((self.bits(*tmp), before));
            for k in (first..end).filter(|&k| mask[k]) {
                value[k] = B::W(*tmp, (k - first) as u32);
            }
            let map = if *nba { &mut self.nba } else { &mut self.blk };
            map.insert(*wire, Rc::new(value));
            starts.push(first);
        }
        for (c, i, dst, src) in writes {
            let bit = |k: usize| B::W(temps[i].2, (k - starts[i]) as u32);
            sw.cases[c]
                .actions
                .push((dst.into_iter().map(bit).collect(), src));
        }
        case.switches.push(sw);
    }

    fn instance(&mut self, child: InstanceId) {
        let c = &self.design[child];
        if c.kind == InstanceKind::Interface {
            self.interface_connections(child);
            return;
        }
        let ty = match c.kind {
            InstanceKind::Blackbox => {
                let wide = |c: &Connection| c.expr.as_ref().is_some_and(|e| e.width > 1);
                let element = self.elements.get(&child);
                let ty = ident(&c.definition);
                match element.filter(|_| c.connections.iter().any(wide)) {
                    // Only Yosys can know whether the elements share a
                    // connection or split it (LRM 23.3.3.5).
                    Some((k, n)) => format!("$array:{k}:{n}:{ty}"),
                    None => ty,
                }
            }
            _ => match self.names.get(&child) {
                Some(n) => ident(n),
                None => return,
            },
        };
        let name = self.cell_names.get(&child).cloned().unwrap_or_default();
        let mut text = self.marks(&c.attributes, c.span);
        let _ = writeln!(text, "  cell {ty} {name}");
        let mut outputs = Vec::new();
        if c.kind == InstanceKind::Blackbox {
            for p in c.params.iter().filter(|p| !p.local) {
                let (kind, value) = match &p.value {
                    ParamValue::Value(Value::Logic(v), _) => {
                        let kind = if v.is_signed() { "signed " } else { "" };
                        (kind, self.text(&konst(v)))
                    }
                    ParamValue::Value(Value::Str(v), _) => ("", quoted(v)),
                    ParamValue::Value(Value::Real(r), _) => ("real ", format!("\"{r:?}\"")),
                    _ => {
                        self.unsupported(p.span, &format!("parameter '{}' of this type", p.name));
                        continue;
                    }
                };
                let name = match p.name.starts_with('$') {
                    true => p.name.clone(),
                    false => ident(&p.name),
                };
                let _ = writeln!(text, "    parameter {kind}{name} {value}");
            }
        }
        for (conn, port, signal) in connected(c) {
            let Some(e) = &conn.expr else { continue };
            // Yosys names the ports of an unknown module by position from 1.
            let pin = match conn.port.parse::<usize>() {
                Ok(k) if c.kind == InstanceKind::Blackbox => format!("${}", k + 1),
                _ => ident(&conn.port),
            };
            if port.is_some_and(|p| p.direction == Direction::Interface) {
                continue;
            }
            let signal = signal.and_then(|k| c.signals.get(k));
            let width = signal.map_or(e.width, total_width);
            let output =
                port.is_some_and(|p| matches!(p.direction, Direction::Out | Direction::InOut));
            let sig = if output {
                let one_way = port.filter(|p| p.direction == Direction::Out);
                let signed = signal.is_some_and(|s| s.ty.signed);
                let bits = self.port_targets(child, conn, e, width, one_way.map(|_| signed));
                outputs.push((conn.port.clone(), bits.clone()));
                bits
            } else {
                self.value(e, width)
            };
            let _ = writeln!(text, "    connect {} {}", pin, self.text(&sig));
        }
        self.cells.push_str(&text);
        self.instances.push(Cell {
            child,
            end: self.cells.len(),
            outputs,
        });
        self.cells.push_str("  end\n");
    }

    /// Connects the ports that other modules use of what is in each child.
    /// All of them are known only when the whole module is written.
    fn extra_connections(&mut self) {
        let instances = std::mem::take(&mut self.instances);
        // A signal that one child gets can come from any other.
        let given: Vec<_> = instances.iter().map(|c| self.given_to(c)).collect();
        let cells = std::mem::take(&mut self.cells);
        let mut from = 0;
        for (cell, given) in instances.iter().zip(given) {
            let mut connections = self.taken_from(cell);
            connections.extend(given);
            self.cells.push_str(&cells[from..cell.end]);
            from = cell.end;
            for (port, bits) in connections {
                let line = format!("    connect {} {}\n", ident(&port), self.text(&bits));
                self.cells.push_str(&line);
            }
        }
        self.cells.push_str(&cells[from..]);
    }

    /// Signals of the instances below `cell` that are used here or above.
    fn taken_from(&mut self, cell: &Cell) -> Vec<(String, Sig)> {
        let name = relative_path(self.design, cell.child);
        let hier = self.hier;
        let below = self.names.get(&cell.child);
        let below = below.and_then(|n| hier.ports.get(n));
        let mut shared = Vec::new();
        for (port, wire) in self.extra.get(name).cloned().unwrap_or_default() {
            let mut outputs = cell.outputs.iter();
            if let Some((_, bits)) = outputs.find(|(p, _)| **p == *port) {
                let whole = self.bits(wire);
                self.driven
                    .extend((0..whole.len()).map(|i| (wire, i as u32)));
                self.connects.push((whole, bits.clone()));
                continue;
            }
            let of_port = below.and_then(|v| v.iter().find(|p| p.name == port));
            let driven = of_port.map_or(&[][..], |p| &p.driven);
            if of_port.is_some_and(|p| p.both) {
                let bits = self.bits(wire);
                self.driven
                    .extend((0..bits.len()).map(|i| (wire, i as u32)));
                shared.push((port, bits));
                continue;
            }
            shared.extend(self.shared(&port, driven, wire));
        }
        shared
    }

    /// Signals from elsewhere, and of interfaces, that `cell` uses.
    fn given_to(&mut self, cell: &Cell) -> Vec<(String, Sig)> {
        let c = &self.design[cell.child];
        let hier = self.hier;
        let spec = self.names.get(&cell.child);
        let mut shared = Vec::new();
        let ups = spec.and_then(|n| hier.ups.get(n));
        for up in ups.map_or(&[][..], Vec::as_slice) {
            let Some(w) = self.signal_wire(up.signal, c.span) else {
                continue;
            };
            shared.extend(self.shared(&up.name, &up.driven, w));
        }
        let ifaces = self.ifaces;
        let ports = spec.map_or(&[][..], |n| ifaces.ports(n));
        let behind: HashMap<_, _> = interfaces_behind(self.design, c).into_iter().collect();
        for ip in ports {
            let sig = ip.signal(&behind);
            let Some(&w) = sig.and_then(|s| self.foreign.get(&s)) else {
                self.unsupported(c.span, &format!("interface port '{}'", ip.name));
                continue;
            };
            shared.extend(self.shared(&ip.name, &ip.driven, w));
        }
        shared
    }
}

/// The branch a case with a constant selector and constant labels takes:
/// the first matching item, or `branches.len()` for the default.
fn constant_case(sel: &Sig, branches: &[(Vec<Sig>, Body)]) -> Option<usize> {
    let known = |s: &Sig| s.iter().all(|b| matches!(b, B::C(_)));
    if !known(sel) || sel.iter().any(|b| matches!(b, B::C(b'x' | b'z'))) {
        return None;
    }
    if !branches.iter().all(|(c, _)| c.iter().all(known)) {
        return None;
    }
    let hit = |label: &Sig| {
        label
            .iter()
            .zip(sel)
            .all(|(l, s)| *l == B::C(b'-') || l == s)
    };
    Some(
        branches
            .iter()
            .position(|(c, _)| c.iter().any(hit))
            .unwrap_or(branches.len()),
    )
}

fn flatten_lvalue(e: &Expr, out: &mut Vec<Expr>) {
    match &e.kind {
        ExprKind::Concat(parts) => {
            for p in parts {
                flatten_lvalue(p, out);
            }
        }
        _ => out.push(e.clone()),
    }
}

fn total_width(s: &verilox_elab::Signal) -> u32 {
    s.ty.unpacked_sizes()
        .iter()
        .fold(s.ty.width(), |w, &n| w.saturating_mul(n))
        .max(1)
}
