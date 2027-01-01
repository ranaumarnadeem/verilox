// SPDX-License-Identifier: Apache-2.0
mod interfaces;
mod modules;
mod packages;
mod share;

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use verilox_const::LogicVec;
use verilox_diag::{Code, Diagnostic, Severity};
use verilox_hir::internal as ast;
use verilox_hir::internal::with_stack;
use verilox_hir::{DefKind, Definition, Library};
use verilox_span::Span;
use verilox_syntax::internal::{green_text, GreenNodeData, SyntaxNodePtr};
use verilox_syntax::{SyntaxKind, SyntaxNode};

use crate::eval::{
    bits_text, literal_too_wide, literal_value, real_bits, real_of, string_bits, string_ty,
    unflatten, ConstCall, Literal, Missing, Reads, Shape,
};
use crate::inline::Header;
use crate::ir::{CaseKind, SignalId};
use crate::list::List;
use crate::lower::{flatten, is_relation, pull, pull_name, pull_type, supply, total_width};
use crate::scope::{Env, Frame, FrameId, Sym};
use crate::ty::{Base, Ty, Value};
use crate::unroll::{INITIAL_NODES, UNROLL_NODES};
use crate::{
    Attribute, Design, Direction, Instance, InstanceId, InstanceKind, Instances, Item, Options,
    Param, ParamValue, Port, Scope, Signal, SignalKind,
};
use interfaces::{Bindings, Declared};
use modules::{Interface, Module, Open};
pub use packages::item_names;
use packages::{Exports, Offers};
pub(crate) use share::Copied;
use share::{inputs_key, Context, Finished};

/// Net types that give an undriven port a value.
const PULLED_PORT: &[SyntaxKind] = &[
    SyntaxKind::KwTri0,
    SyntaxKind::KwTri1,
    SyntaxKind::KwTrireg,
    SyntaxKind::KwSupply0,
    SyntaxKind::KwSupply1,
];
const MAX_DEPTH: usize = 256;
const MAX_ITERATIONS: usize = if cfg!(fuzzing) { 1 << 10 } else { 1 << 16 };
/// Instances that a design can have.
pub const MAX_INSTANCES: usize = 1 << 20;

/// A parameter override, evaluated where it is written unless its value
/// depends on the type of the parameter.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum OvrVal {
    Value(Value, Ty),
    Type(Ty),
    /// Until the parameter is declared.
    Written(Rc<Written>),
    Empty,
}

/// An expression with the scope it is written in.
#[derive(Debug)]
pub(crate) struct Written {
    node: SyntaxNode,
    env: Env,
    /// What its names stand for.
    names: Vec<Option<Sym>>,
}

impl PartialEq for Written {
    /// Whether both have the same value for every type.
    fn eq(&self, other: &Written) -> bool {
        self.node.green() == other.node.green() && self.names == other.names
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Override {
    name: Option<String>,
    pos: Option<usize>,
    val: OvrVal,
    span: Option<Span>,
}

/// How a parameter is declared: its type, `None` for the type of the value
/// (LRM 6.20.2), and the sign written without a type.
#[derive(Clone)]
pub(crate) struct ParamType {
    ty: Option<Ty>,
    signed: Option<bool>,
}

type Inherited = Vec<(Vec<String>, OvrVal, Option<Span>)>;

struct Defparam {
    target: SyntaxNode,
    /// Where the target is in the instance around it, once its indices are
    /// known.
    path: Option<Vec<String>>,
    value: SyntaxNode,
    env: Env,
    span: Option<Span>,
}

/// A parameter value that the sources give from outside the design.
struct Given {
    path: Vec<String>,
    val: OvrVal,
    span: Option<Span>,
    used: bool,
}

/// The names that the items of one scope declare, collected when first needed.
struct ScopeNames<'n> {
    nodes: &'n [SyntaxNode],
    names: OnceCell<HashSet<String>>,
}

impl<'n> ScopeNames<'n> {
    fn new(nodes: &'n [SyntaxNode]) -> Self {
        ScopeNames {
            nodes,
            names: OnceCell::new(),
        }
    }

    fn contains(&self, name: &str) -> bool {
        let names = self.names.get_or_init(|| declared_names(self.nodes));
        names.contains(name)
    }
}

struct Pending {
    env: Rc<Env>,
    inst: SyntaxNode,
    hier: SyntaxNode,
    def: Definition,
}

/// The module instances of an instance, which are elaborated after its items.
#[derive(Default)]
pub(crate) struct Awaited {
    pending: Vec<Pending>,
    /// The scopes that declare each name, collected when first needed.
    names: OnceCell<HashMap<String, Vec<FrameId>>>,
}

impl Awaited {
    fn contains(&self, frame: FrameId, name: &str) -> bool {
        let names = self.names.get_or_init(|| {
            let mut names: HashMap<String, Vec<FrameId>> = HashMap::new();
            for p in &self.pending {
                if let (Some(name), Some(f)) = (ast::name_of(&p.hier), p.env.frames.last()) {
                    names.entry(name).or_default().push(*f);
                }
            }
            names
        });
        names.get(name).is_some_and(|f| f.contains(&frame))
    }
}

/// What is found under a name around an instance.
pub(crate) enum Near {
    Scope(Sym),
    /// An instance that is not elaborated yet.
    Awaited,
}

/// The port connections of instances that one name creates.
struct Connected {
    hier: SyntaxNode,
    name: String,
    conns: HashMap<String, Conn>,
    bound: Vec<Bindings>,
    ids: Vec<InstanceId>,
}

/// What names a member of an instance that is not elaborated yet.
enum Deferred {
    Item(SyntaxNode),
    Connections(Connected),
}

pub(crate) struct InstState {
    pub id: InstanceId,
    pub nettype_none: bool,
    key: String,
    context: Context,
    overrides: Vec<Override>,
    /// The overrides whose values are known, for [`Elab::param_types`].
    bound: String,
    used: Vec<bool>,
    positional: usize,
    has_port_list: bool,
    pending: Vec<Pending>,
    /// Those of `pending` while they are elaborated.
    pub awaited: Option<Rc<Awaited>>,
    connections: Vec<(Rc<Env>, Connected)>,
    pub checks: Vec<(Rc<Env>, SyntaxNode)>,
    /// The scope of the last item, which the next one is mostly in too.
    env: Option<Rc<Env>>,
    defparams: Vec<Defparam>,
    inherited: Inherited,
    ifaces: Bindings,
    /// The ports of an old header, each with what it stands for.
    port_order: Vec<(String, Option<SyntaxNode>, SyntaxNode)>,
    port_dirs: HashMap<String, Direction>,
    blackboxes: Vec<(Rc<Env>, SyntaxNode, Vec<InstanceId>)>,
    signal_index: HashMap<String, usize>,
    /// Declarations seen of each signal, as `DECL_*` bits.
    decls: HashMap<String, u8>,
}

impl InstState {
    fn share(&mut self, env: &Env) -> Rc<Env> {
        match &self.env {
            Some(last) if last.is_same(env) => Rc::clone(last),
            _ => Rc::clone(self.env.insert(Rc::new(env.clone()))),
        }
    }

    /// The state of an instance whose elaboration is done, for lowering an
    /// item of it again.
    fn bare(id: InstanceId, nettype_none: bool) -> InstState {
        InstState {
            id,
            nettype_none,
            key: String::new(),
            context: Context::default(),
            overrides: Vec::new(),
            bound: String::new(),
            used: Vec::new(),
            positional: 0,
            has_port_list: false,
            pending: Vec::new(),
            awaited: None,
            connections: Vec::new(),
            checks: Vec::new(),
            env: None,
            defparams: Vec::new(),
            inherited: Vec::new(),
            ifaces: Bindings::new(),
            port_order: Vec::new(),
            port_dirs: HashMap::new(),
            blackboxes: Vec::new(),
            signal_index: HashMap::new(),
            decls: HashMap::new(),
        }
    }
}

/// The names given to the elaborations of one module.
#[derive(Default)]
struct ModuleNames {
    plain: bool,
    numbered: usize,
}

struct Spawn<'d> {
    def: &'d Definition,
    name: String,
    path: String,
    parent: Option<InstanceId>,
    overrides: Vec<Override>,
    ifaces: Bindings,
    span: Option<Span>,
    inherited: Inherited,
}

/// A port connection as written: `expr` is `None` for `.p()` and for
/// implicit `.p` and `.*` connections, which have `implicit` set.
#[derive(Clone, Debug)]
pub(crate) struct Conn {
    pub expr: Option<SyntaxNode>,
    pub implicit: bool,
    pub span: Option<Span>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeclFrom {
    /// The net of a port, which the header alone declares.
    Header,
    Port,
    AnsiPort,
    Data,
    Net,
    Implicit,
}

type Sizes = HashMap<(SyntaxNode, bool), (Vec<FrameId>, Value)>;

pub(crate) struct Elab<'a> {
    pub lib: &'a Library,
    pub(crate) opts: &'a Options,
    pub diags: Vec<Diagnostic>,
    pub instances: Instances,
    /// Port names, one copy of each.
    pub(crate) names: HashSet<Arc<str>>,
    pub frames: Vec<Frame>,
    pub unit: FrameId,
    packages: HashMap<String, Option<FrameId>>,
    given: Vec<Given>,
    /// What packages export, by their scope.
    exports: HashMap<FrameId, Exports>,
    /// What they offer under each name that was looked for.
    offers: HashMap<String, Offers>,
    /// The scopes of the packages that are not read to their end.
    unread: HashSet<FrameId>,
    inst_frames: HashMap<InstanceId, FrameId>,
    /// Copy equal instances instead of elaborating each.
    share: bool,
    finished: HashMap<String, Vec<Finished>>,
    /// The next parameter with an override that depends on its type, by the
    /// definition and the overrides whose values are known before it.
    param_types: HashMap<String, (usize, ParamType)>,
    /// In order of where the copies start.
    copies: Vec<Copied>,
    /// Modules elaborated on their own, by specialization.
    modules: HashMap<String, Vec<Module>>,
    module_names: HashMap<String, ModuleNames>,
    /// Modules being elaborated on their own, outermost first.
    open: Vec<Open>,
    interfaces: HashMap<InstanceId, Rc<Interface>>,
    /// The interface ports that each definition declares.
    declared_ports: HashMap<SyntaxNode, Rc<Vec<Declared>>>,
    /// Instances that references through other instances name.
    parts: HashMap<(InstanceId, InstanceId), InstanceId>,
    pub stack: Vec<InstState>,
    blackboxed: HashSet<String>,
    /// Modules that were inside themselves at the deepest level: the other
    /// instances in them do not end either.
    endless: HashSet<String>,
    /// Whether any `let` is declared, so expressions may stand for one.
    /// Dimensions without a known size, whose type is a guess.
    pub(crate) unsized_dims: HashSet<Span>,
    pub(crate) has_lets: bool,
    /// How many lets and default arguments the current item expanded.
    pub(crate) expansions: usize,
    /// The headers of functions and tasks being read, innermost last.
    pub(crate) headers: Vec<(Header, SyntaxNode, Vec<FrameId>)>,
    /// How many were read for the outermost.
    pub(crate) headers_read: usize,
    /// Whether a modport has port expressions.
    pub(crate) has_port_exprs: bool,
    /// Items that name a member of an instance still being elaborated, such
    /// as a sibling declared later, lowered again once the design is done.
    deferred: Vec<(Vec<InstanceId>, bool, Rc<Env>, Deferred)>,
    /// Types and parameters declared outside of modules, with their file.
    file_names: HashSet<(Option<usize>, String)>,
    /// The functions and tasks that are called, with the instances around the
    /// first call.
    bodies: Vec<(Vec<InstanceId>, SyntaxNode, Vec<FrameId>)>,
    called: HashSet<(SyntaxNode, Vec<FrameId>)>,
    /// Set when a name is missing from an instance still being elaborated.
    pub(crate) later: bool,
    pub(crate) finalizing: bool,
    loop_blocks: usize,
    /// Generate loops over the iteration limit, not elaborated in any instance
    /// from then on.
    runaway_loops: HashSet<SyntaxNode>,
    /// The statement whose event control starts the `always` block being
    /// lowered, or its first statement.
    pub(crate) timing: Option<SyntaxNode>,
    /// Whether an `initial` or `final` procedure is being lowered.
    pub(crate) once: bool,
    /// Where an expression is reported as not followed. Such a report is
    /// dropped when the design has an error, which can be the reason.
    pub(crate) unknown: HashSet<Span>,
    /// The static variables declared in the procedure being lowered.
    pub(crate) statics: Vec<crate::statics::Static>,
    /// The variables of blocks that the current module reads by their path.
    pub(crate) shared: Rc<HashSet<Vec<String>>>,
    pub(crate) shared_in: HashMap<SyntaxNode, Rc<HashSet<Vec<String>>>>,
    /// The instance and name of the generate block that each frame is of.
    pub(crate) block_scopes: HashMap<FrameId, (InstanceId, String)>,
    /// The last names of every hierarchical name in the sources, collected
    /// when a named block declares a variable.
    pub(crate) paths: Option<Rc<HashSet<Vec<String>>>>,
    /// Instance and position of each `pullup` and `pulldown`.
    pub(crate) pulls: Vec<(InstanceId, Span)>,
    pub(crate) primitives: HashMap<SyntaxNode, Rc<crate::udp::Primitive>>,
    instance_limit_reported: bool,
    fallback: Option<Span>,
    /// File of the item being lowered, for cheap span lookups.
    pub cur_unit: Option<usize>,
    /// Syntax nodes the procedural `for` loops being lowered may still
    /// unroll: shared by one instance, or by one loop nest outside instances.
    pub unroll_left: Option<usize>,
    /// The modules at the top of the design.
    pub top_names: HashSet<String>,
    /// Typedefs being resolved for a use before them.
    pub completing: Vec<SyntaxNode>,
    /// The same for `initial` and `final` blocks of the instance, so that
    /// their loops leave those of its logic alone.
    pub once_left: Option<usize>,
    /// What loops in `initial` blocks may unroll on top, in the whole design.
    pub initial_left: usize,
    pub jumps: crate::unroll::Jumps,
    /// Spans already reported by the checks of constant expressions and
    /// type names, which see one node several times.
    pub(crate) const_seen: HashSet<Span>,
    /// Items searched for repeated conditions and operands.
    pub(crate) searched: HashSet<Span>,
    /// Names of classes and covergroups, and of forward typedefs, in all
    /// files. Filled on first use.
    pub(crate) opaque: Option<(HashSet<String>, HashSet<String>)>,
    pub(crate) specparams: HashSet<(FrameId, String)>,
    pub inlining: crate::inline::Inlining,
    pub call_effects: crate::inline::EffectsCache,
    /// Finished constant function calls by function and argument hash.
    pub calls: HashMap<(SyntaxNode, u64), Vec<ConstCall>>,
    /// Outside names read by the constant function calls in progress,
    /// innermost last.
    pub reads: Vec<Reads>,
    /// Steps the constant function evaluation in progress may still take.
    pub steps_left: Option<u64>,
    /// Whether an expression that has to be constant is being evaluated, and
    /// what in it was found to have no value.
    pub(crate) watched: bool,
    pub(crate) missing: Option<Missing>,
    /// Whether the evaluation in progress stopped at a limit that is reported
    /// already.
    pub stopped: bool,
    /// The counts, bounds and widths known inside the one being evaluated,
    /// by whether what has no value is noted, with the scope they are in.
    pub(crate) sizes: Option<Sizes>,
    /// The assignments and increments inside the expressions of constant
    /// functions.
    pub(crate) effects: HashMap<SyntaxNode, Rc<[SyntaxNode]>>,
    /// Names of lowered functions by instance, declaration and the values of
    /// the arguments they are lowered for.
    pub lowered_fns: HashMap<(InstanceId, SyntaxNode, Vec<FrameId>, String), String>,
    /// Names of lowered functions, with the last number given to each.
    pub fn_names: HashMap<(InstanceId, String), u32>,
    /// Result type of the function body being lowered.
    pub fn_result: Option<Ty>,
    /// Index of each file's tree root in the library.
    roots: HashMap<SyntaxNode, usize>,
    /// Literals by the address of their green node, which `lib` keeps alive
    /// and which equal literals of a file share.
    pub literals: HashMap<*const GreenNodeData, Literal>,
    /// The constants a loop that last unrolled to its end left behind.
    pub loop_exits: HashMap<SyntaxNode, Vec<(String, Value)>>,
    /// What reads a variable of a module other than as the variable of a loop.
    pub loop_readers: HashMap<(SyntaxNode, String), Rc<Vec<SyntaxNode>>>,
    /// Set by the loop that just ended because its condition became false.
    pub loop_exit: Option<Vec<(String, Value)>>,
    /// Qualified names of nettypes, whose declarations declare nets.
    nettypes: HashSet<String>,
}

pub(crate) fn run(lib: &Library, options: &Options, share: bool) -> Design {
    with_stack(lib, |lib| Elab::new(lib, options, share).run())
}

/// The modules with one of the dimensions `dims`. Widths in them are not the
/// ones that were meant.
fn guessed_widths(lib: &Library, dims: &HashSet<Span>) -> Vec<Span> {
    let modules = lib.units.iter().flat_map(|u| u.root.children());
    let whole = |m: SyntaxNode| {
        // The span of a node is that of its first token.
        let spans: Vec<Span> = m.descendants().filter_map(|n| lib.span(&n)).collect();
        let first = *spans.first()?;
        spans.iter().find(|s| dims.contains(s))?;
        let own = spans.iter().filter(|s| s.file == first.file);
        let end = own.map(|s| s.end).max()?;
        Some(Span { end, ..first })
    };
    modules.filter_map(whole).collect()
}

impl<'a> Elab<'a> {
    pub(crate) fn intern(&mut self, name: &str) -> Arc<str> {
        if let Some(n) = self.names.get(name) {
            return n.clone();
        }
        let n: Arc<str> = Arc::from(name);
        self.names.insert(n.clone());
        n
    }

    pub fn new(lib: &'a Library, opts: &'a Options, share: bool) -> Elab<'a> {
        Elab {
            lib,
            opts,
            diags: Vec::new(),
            instances: Instances::default(),
            frames: vec![Frame::default()],
            unit: 0,
            packages: HashMap::new(),
            given: Vec::new(),
            exports: HashMap::new(),
            offers: HashMap::new(),
            unread: HashSet::new(),
            inst_frames: HashMap::new(),
            share: share && opts.expand,
            finished: HashMap::new(),
            param_types: HashMap::new(),
            copies: Vec::new(),
            modules: HashMap::new(),
            module_names: HashMap::new(),
            open: Vec::new(),
            interfaces: HashMap::new(),
            declared_ports: HashMap::new(),
            parts: HashMap::new(),
            stack: Vec::new(),
            blackboxed: HashSet::new(),
            endless: HashSet::new(),
            unsized_dims: HashSet::new(),
            has_lets: false,
            expansions: 0,
            headers: Vec::new(),
            headers_read: 0,
            has_port_exprs: false,
            deferred: Vec::new(),
            file_names: HashSet::new(),
            bodies: Vec::new(),
            called: HashSet::new(),
            later: false,
            finalizing: false,
            loop_blocks: 0,
            runaway_loops: HashSet::new(),
            timing: None,
            once: false,
            unknown: HashSet::new(),
            statics: Vec::new(),
            shared: Rc::default(),
            shared_in: HashMap::new(),
            block_scopes: HashMap::new(),
            paths: None,
            pulls: Vec::new(),
            primitives: HashMap::new(),
            instance_limit_reported: false,
            fallback: lib.units.first().map(|u| Span::new(u.file, 0, 0)),
            cur_unit: None,
            unroll_left: None,
            once_left: None,
            top_names: HashSet::new(),
            completing: Vec::new(),
            initial_left: INITIAL_NODES,
            jumps: crate::unroll::Jumps::default(),
            const_seen: HashSet::new(),
            searched: HashSet::new(),
            opaque: None,
            specparams: HashSet::new(),
            inlining: crate::inline::Inlining::default(),
            call_effects: HashMap::new(),
            calls: HashMap::new(),
            reads: Vec::new(),
            steps_left: None,
            watched: false,
            missing: None,
            stopped: false,
            sizes: None,
            effects: HashMap::new(),
            lowered_fns: HashMap::new(),
            fn_names: HashMap::new(),
            loop_readers: HashMap::new(),
            fn_result: None,
            loop_exits: HashMap::new(),
            loop_exit: None,
            names: HashSet::new(),
            nettypes: HashSet::new(),
            literals: HashMap::new(),
            roots: lib
                .units
                .iter()
                .enumerate()
                .map(|(i, u)| (u.root.clone(), i))
                .collect(),
        }
    }

    pub fn run(mut self) -> Design {
        self.check_literals();
        self.check_redefined();
        let unit_env = Env {
            frames: vec![self.unit],
            ..Env::default()
        };
        let unit_items: Vec<SyntaxNode> = self.lib.unit_items().collect();
        self.items(&unit_env, unit_items, false);
        self.given_parameters(&unit_env);
        let mut tops = Vec::new();
        let picked = self.pick_tops();
        self.top_names = picked.iter().map(|d| d.name.clone()).collect();
        for def in picked {
            let inherited = self.given_for(&def.name);
            if !self.opts.expand {
                tops.push(self.top_module(&def, inherited));
                continue;
            }
            let id = self.instantiate(Spawn {
                def: &def,
                name: def.name.clone(),
                path: def.name.clone(),
                parent: None,
                overrides: Vec::new(),
                ifaces: HashMap::new(),
                span: None,
                inherited,
            });
            tops.push(id);
        }
        for &top in &tops {
            for port in self.instances[top].ports.clone().iter() {
                self.lost_pull(top, port);
            }
        }
        self.unused_given();
        self.finalizing = true;
        for (chain, nettype_none, env, deferred) in std::mem::take(&mut self.deferred) {
            let last = chain.len() - 1;
            for (k, &i) in chain.iter().enumerate() {
                self.stack
                    .push(InstState::bare(i, k == last && nettype_none));
            }
            let module = self.instances[chain[last]].definition.clone();
            if let Some(def) = self.lib.find(&module) {
                self.find_shared(&def.node);
            }
            match deferred {
                Deferred::Item(node) => self.check_item(&env, &node),
                Deferred::Connections(c) => _ = self.connect(&env, &c),
            }
            self.stack.truncate(self.stack.len() - chain.len());
        }
        while let Some((chain, node, frames)) = self.bodies.pop() {
            let outer = self.stack.len();
            let bare = chain.iter().map(|&i| InstState::bare(i, false));
            self.stack.extend(bare);
            self.body_widths(&node, frames);
            self.stack.truncate(outer);
        }
        let wrong = self.diags.iter().any(|d| d.severity() == Severity::Error);
        let unknown = self.unknown;
        let guessed = match wrong && !self.unsized_dims.is_empty() {
            true => guessed_widths(self.lib, &self.unsized_dims),
            false => Vec::new(),
        };
        let inside = |m: &Span, s: Span| m.file == s.file && m.start <= s.start && s.end <= m.end;
        let of_a_guess = |d: &Diagnostic| match d.code {
            Code::PortWidth => !guessed.is_empty(),
            Code::WidthTrunc | Code::SelectRange | Code::ConstCompare => {
                guessed.iter().any(|m| inside(m, d.span))
            }
            _ => false,
        };
        let mut seen = HashSet::new();
        let diagnostics = self
            .diags
            .into_iter()
            .filter(|d| !(wrong && d.code == Code::Unfollowed && unknown.contains(&d.span)))
            .filter(|d| !of_a_guess(d))
            .filter(|d| seen.insert((d.code, d.span, d.message.clone())))
            .collect();
        Design {
            instances: self.instances,
            copies: self.copies,
            tops,
            expanded: self.opts.expand,
            diagnostics,
        }
    }

    pub fn diag(&mut self, code: Code, span: Option<Span>, message: impl Into<String>) {
        if let Some(span) = span.or(self.fallback) {
            self.diags.push(Diagnostic::new(code, span, message));
        }
    }

    pub(crate) fn note_call(&mut self, node: &SyntaxNode, frames: &[FrameId]) {
        if self.called.insert((node.clone(), frames.to_vec())) {
            let chain = self.stack.iter().map(|s| s.id).collect();
            self.bodies.push((chain, node.clone(), frames.to_vec()));
        }
    }

    pub fn new_frame(&mut self) -> FrameId {
        self.frames.push(Frame::default());
        self.frames.len() - 1
    }

    pub fn current(&self) -> Option<InstanceId> {
        self.stack.last().map(|s| s.id)
    }

    fn check_literals(&mut self) {
        let mut found = Vec::new();
        for unit in &self.lib.units {
            // Equal literals of a file share one green node.
            let mut judged = HashSet::new();
            let faulty = ast::green_nodes(&unit.root, SyntaxKind::LiteralExpr)
                .filter(|l| judged.insert(std::ptr::from_ref(*l)))
                .any(|l| literal_fault(&green_text(l)).is_some());
            if faulty {
                let nodes = unit.root.descendants();
                let literals = nodes.filter(|n| n.kind() == SyntaxKind::LiteralExpr);
                found.extend(
                    literals
                        .filter_map(|l| Some((self.lib.span(&l), literal_fault(&ast::text(&l))?))),
                );
            }
        }
        found.sort_by_key(|(_, (code, _))| *code != Code::LiteralTrunc);
        for (span, (code, message)) in found {
            self.diag(code, span, message);
        }
    }

    /// LRM 3.13: a name is defined once among the packages, and once among
    /// the modules, interfaces and primitives. A file read twice defines
    /// nothing twice.
    fn check_redefined(&mut self) {
        let lib = self.lib;
        let mut seen = HashSet::new();
        for (old, new) in lib.redefined() {
            let at = |d: &Definition| lib.span(&ast::child(&d.node, SyntaxKind::Name)?);
            let (first, Some(span)) = (at(old), at(new)) else {
                continue;
            };
            seen.extend(first);
            if !seen.insert(span) {
                continue;
            }
            let kind = match new.kind {
                DefKind::Module => "module",
                DefKind::Interface => "interface",
                DefKind::Primitive => "primitive",
                _ => "package",
            };
            let message = format!("{kind} '{}' is defined again", new.name);
            self.diags.push(
                Diagnostic::new(Code::ModuleRedefined, span, message)
                    .with_note(first, "previous definition, which is not used"),
            );
        }
    }

    /// Reads the parameter values that come with the sources, in the scope of
    /// the compilation unit.
    fn given_parameters(&mut self, env: &Env) {
        let Some(node) = ast::parameters(self.lib) else {
            return;
        };
        let Some(values) = ast::child(node, SyntaxKind::ParamValueAssign) else {
            return;
        };
        self.const_names(env, &values, false);
        for o in self.overrides(env, &values) {
            let path = o.name.unwrap_or_default();
            if o.val == OvrVal::Empty {
                let message = format!("expected a value for parameter '{path}'");
                self.diag(Code::ExpectedToken, o.span, message);
                continue;
            }
            let path: Vec<String> = path.split('.').map(str::to_string).collect();
            self.given.retain(|g| g.path != path);
            self.given.push(Given {
                path,
                val: o.val,
                span: o.span,
                used: false,
            });
        }
    }

    /// The given values for the top module `top` and what is below it: a
    /// plain name is a parameter of every top module, and a path can start
    /// with the name of one.
    fn given_for(&self, top: &str) -> Inherited {
        let given = self.given.iter().map(|g| {
            let path = match g.path.as_slice() {
                [first, rest @ ..] if first == top && !rest.is_empty() => rest,
                path => path,
            };
            (path.to_vec(), g.val.clone(), g.span)
        });
        given.collect()
    }

    /// Whether `span` is that of a given value, which is `used` if so.
    fn is_given(&mut self, span: Option<Span>, used: bool) -> bool {
        let given = self.given.iter_mut().find(|g| g.span == span);
        given.map(|g| g.used |= used).is_some()
    }

    fn unused_given(&mut self) {
        for g in std::mem::take(&mut self.given) {
            if !g.used {
                let message = format!("no top module has a parameter '{}'", g.path.join("."));
                self.diag(Code::ParamUnknown, g.span, message);
            }
        }
    }

    fn pick_tops(&mut self) -> Vec<Definition> {
        let opts = self.opts;
        if !opts.tops.is_empty() {
            let mut out = Vec::new();
            for t in &opts.tops {
                match self.lib.find(t) {
                    Some(d) if matches!(d.kind, DefKind::Module | DefKind::Interface) => {
                        out.push(d.clone())
                    }
                    _ => self.diag(
                        Code::UnknownModule,
                        None,
                        format!("unknown top module '{t}'"),
                    ),
                }
            }
            return out;
        }
        let mut used = HashSet::new();
        for d in &self.lib.definitions {
            let instantiations = ast::green_nodes(&d.node, SyntaxKind::Instantiation);
            used.extend(instantiations.filter_map(ast::instantiated));
        }
        let mut tops: Vec<Definition> = self
            .lib
            .definitions
            .iter()
            .filter(|d| d.kind == DefKind::Module && !d.library && !used.contains(d.name.as_str()))
            .cloned()
            .collect();
        // LRM 6.20.1: a module that needs a value for a parameter is no top.
        if tops.iter().any(|d| !needs_values(&d.node)) {
            tops.retain(|d| !needs_values(&d.node));
        }
        tops.sort_by(|a, b| a.name.cmp(&b.name));
        tops
    }

    /// Looks up `name` from `env`: locals, then frames innermost first, each
    /// frame's own names before its wildcard imports (LRM 26.3).
    pub fn lookup(&mut self, env: &Env, name: &str) -> Option<Sym> {
        for f in env.locals.iter().rev() {
            if let Some(s) = f.names.get(name) {
                return Some(s.clone());
            }
            let mut packages = f.wildcard.iter();
            if let Some(s) = packages.find_map(|p| self.package_sym(p, name)) {
                return Some(s);
            }
        }
        let found = self.lookup_frames(&env.frames, name);
        if let Some(r) = self.reads.last_mut() {
            if r.frames == env.frames && !r.names.contains_key(name) {
                r.names.insert(name.to_string(), found.clone());
            }
        }
        found
    }

    /// Looks up `name` in `frames` only.
    pub fn lookup_frames(&mut self, frames: &[FrameId], name: &str) -> Option<Sym> {
        for &fid in frames.iter().rev() {
            if let Some(s) = self.frames[fid].names.get(name) {
                return Some(s.clone());
            }
            if let Some((declared, both)) = self.wildcard(fid, name) {
                let sym = self.frames[declared].names.get(name);
                return sym.filter(|_| both.is_none()).cloned();
            }
        }
        None
    }

    pub fn package_frame(&mut self, name: &str) -> Option<FrameId> {
        if name == "$unit" {
            return Some(self.unit);
        }
        if let Some(f) = self.packages.get(name) {
            return *f;
        }
        let def = self.lib.find_package(name)?.clone();
        // Inserted first, so that the package can name its own items.
        let frame = self.new_frame();
        self.packages.insert(name.to_string(), Some(frame));
        self.unread.insert(frame);
        let env = Env {
            frames: vec![self.unit, frame],
            type_prefix: format!("{name}::"),
            ..Env::default()
        };
        let saved = std::mem::take(&mut self.stack);
        let items: Vec<SyntaxNode> = def.node.children().collect();
        self.items(&env, items, false);
        self.stack = saved;
        self.unread.remove(&frame);
        Some(frame)
    }

    pub fn define(&mut self, env: &Env, name: String, sym: Sym) {
        if let Some(&f) = env.frames.last() {
            let frame = &mut self.frames[f];
            frame.imported.retain(|(n, _)| *n != name);
            frame.names.insert(name, sym);
        }
    }

    fn spawn_span(&self, s: &Spawn) -> Span {
        s.span
            .or_else(|| self.lib.span(&s.def.node))
            .unwrap_or(Span::new(s.def.file, 0, 0))
    }

    /// Starts elaborating instance `id`, with the overrides of `s`.
    fn enter(&mut self, id: InstanceId, s: &mut Spawn) -> Env {
        let def = s.def;
        let root = self.new_frame();
        self.inst_frames.insert(id, root);
        let env = Env {
            frames: vec![self.unit, root],
            type_prefix: format!("{}.", def.name),
            ..Env::default()
        };
        self.stack.push(InstState {
            id,
            nettype_none: def.default_nettype == "none",
            key: String::new(),
            context: Context {
                unique: !s.inherited.is_empty(),
                height: 1,
                ..Context::default()
            },
            used: vec![false; s.overrides.len()],
            bound: inputs_key(def, &s.overrides, &s.ifaces),
            overrides: std::mem::take(&mut s.overrides),
            positional: 0,
            has_port_list: ast::child(&def.node, SyntaxKind::ParamPortList).is_some(),
            pending: Vec::new(),
            awaited: None,
            connections: Vec::new(),
            checks: Vec::new(),
            env: None,
            blackboxes: Vec::new(),
            defparams: Vec::new(),
            inherited: std::mem::take(&mut s.inherited),
            ifaces: s.ifaces.clone(),
            port_order: Vec::new(),
            port_dirs: HashMap::new(),
            signal_index: HashMap::new(),
            decls: HashMap::new(),
        });
        env
    }

    fn param_ports(&mut self, env: &Env, list: &SyntaxNode) {
        for d in ast::children(list, SyntaxKind::ParamDecl) {
            self.param_decl(env, &d, true, true);
        }
    }

    fn check_items(&mut self, id: InstanceId, checks: Vec<(Rc<Env>, SyntaxNode)>) {
        for (env, node) in checks {
            let diags = self.diags.len();
            let procs = self.instances[id].processes.len();
            self.later = false;
            self.check_item(&env, &node);
            if self.later && !self.finalizing {
                self.withdraw(diags);
                self.instances[id].processes.truncate(procs);
                self.defer(env, Deferred::Item(node));
            }
        }
    }

    fn instantiate(&mut self, mut s: Spawn) -> InstanceId {
        let def = s.def;
        let kind = if def.kind == DefKind::Interface {
            InstanceKind::Interface
        } else {
            InstanceKind::Module
        };
        let span = self.spawn_span(&s);
        if let Some(id) = self.copy_equal(&s, span) {
            if let Some(p) = s.parent {
                self.instances[p].children.push(id);
            }
            return id;
        }
        let loop_blocks = self.loop_blocks;
        let id = self.instances.alloc(Instance::new(
            s.name.clone(),
            s.path.clone(),
            def.name.clone(),
            kind,
            s.parent,
            span,
        ));
        if let Some(p) = s.parent {
            self.instances[p].children.push(id);
        }
        self.keep_interface(id, &s);
        let plain = s.overrides.is_empty() && s.inherited.is_empty();
        let node = def.node.clone();
        let parent_unroll = self.unroll_left.replace(UNROLL_NODES);
        let parent_once = self.once_left.replace(UNROLL_NODES);
        let env = self.enter(id, &mut s);
        let nodes = flatten_regions(node.children().collect());
        let declared = ScopeNames::new(&nodes);
        self.subroutines(&env, &nodes);
        self.prescan_defparams(&env, &nodes);
        self.instances[id].module_attributes = self.attributes(&env, &ast::attributes(&node));
        self.instances[id].definition_span = self.lib.span(&node);
        self.instances[id].open_inputs = def.unconnected_drive;

        let mut body = Vec::new();
        let mut in_header = true;
        for c in node.children() {
            match c.kind() {
                SyntaxKind::Name | SyntaxKind::EndLabel | SyntaxKind::Attribute => {}
                SyntaxKind::ImportDecl if in_header => self.import(&env, &c, &declared),
                SyntaxKind::ParamPortList => {
                    self.param_ports(&env, &c);
                }
                SyntaxKind::PortList => {
                    in_header = false;
                    self.ansi_ports(&env, &c);
                }
                SyntaxKind::NonAnsiPortList => {
                    in_header = false;
                    self.non_ansi_list(&c, &declared);
                }
                _ => {
                    in_header = false;
                    body.push(c);
                }
            }
        }

        // Parameters declared in the body are known only after its items.
        let body_params = def.kind == DefKind::Module
            && !self.stack.last().is_some_and(|st| st.has_port_list)
            && body
                .iter()
                .any(|c| ast::has_token(c, SyntaxKind::KwParameter));
        if !body_params && self.recurses(&s, id, plain, span) {
            self.stack.pop();
            self.unroll_left = parent_unroll;
            self.once_left = parent_once;
            return id;
        }

        self.items(&env, body, true);
        self.unused_overrides(&def.name);
        self.finish_ports(&env);
        if body_params && self.recurses(&s, id, plain, span) {
            self.stack.pop();
            self.unroll_left = parent_unroll;
            self.once_left = parent_once;
            return id;
        }
        let pending = self
            .stack
            .last_mut()
            .map(|st| std::mem::take(&mut st.pending))
            .unwrap_or_default();
        let awaited = Rc::new(Awaited {
            pending,
            ..Awaited::default()
        });
        if let Some(st) = self.stack.last_mut() {
            st.awaited = Some(awaited.clone());
        }
        for p in &awaited.pending {
            self.spawn(&p.env, &p.inst, &p.hier, &p.def);
        }
        drop(awaited);
        let mut checks = Vec::new();
        if let Some(st) = self.stack.last_mut() {
            st.awaited = None;
            checks = std::mem::take(&mut st.checks);
        }
        // What names a variable in a block needs its signal.
        if self.find_shared(&node) {
            let (first, rest) = checks
                .into_iter()
                .partition(|(_, item)| self.declares_shared(item));
            checks = rest;
            self.check_items(id, first);
        }
        let connections = match self.stack.last_mut() {
            Some(st) => std::mem::take(&mut st.connections),
            None => Vec::new(),
        };
        for (env, c) in connections {
            if !self.connect(&env, &c) {
                self.defer(env, Deferred::Connections(c));
            }
        }
        self.check_items(id, checks);
        self.shared = Rc::default();
        let blackboxes = self
            .stack
            .last_mut()
            .map(|st| std::mem::take(&mut st.blackboxes))
            .unwrap_or_default();
        for (env, hier, ids) in blackboxes {
            self.lower_blackbox_connections(&env, &hier, &ids);
        }
        self.unused_defparams(&def.name);
        if let Some(st) = self.stack.pop() {
            self.finish(st, s, loop_blocks);
        }
        self.unroll_left = parent_unroll;
        self.once_left = parent_once;
        id
    }

    /// Drops the diagnostics after the first `keep`, of something that will be
    /// checked again. An implicit net is created only once.
    fn withdraw(&mut self, keep: usize) {
        let dropped = self.diags.split_off(keep);
        for d in &dropped {
            self.const_seen.remove(&d.span);
        }
        let nets = dropped.into_iter().filter(|d| d.code == Code::ImplicitNet);
        self.diags.extend(nets);
    }

    fn defer(&mut self, env: Rc<Env>, what: Deferred) {
        let none = self.stack.last().is_some_and(|st| st.nettype_none);
        // Upward names resolve through the same scopes later.
        let chain = self.scope_chain();
        self.deferred.push((chain, none, env, what));
        // A copy of an instance above would never get it.
        self.unique_below(0);
    }

    /// Checks and lowers the connections of instances. False, without a
    /// diagnostic, when they name an instance that is not elaborated yet.
    fn connect(&mut self, env: &Env, c: &Connected) -> bool {
        let Some(&first) = c.ids.first() else {
            return true;
        };
        let diags = self.diags.len();
        self.later = false;
        self.check_connections(env, &c.hier, &c.conns, first, c.ids.len(), &c.name);
        self.lower_connections(env, &c.conns, &c.ids);
        self.note_interfaces(&c.bound, &c.ids);
        let done = !self.later || self.finalizing;
        if !done {
            self.withdraw(diags);
        }
        done
    }

    /// Whether an instance above is of the same definition with the same
    /// parameter values, or too many are above; reports it.
    fn recurses(&mut self, s: &Spawn, id: InstanceId, plain: bool, span: Span) -> bool {
        if !self.opts.expand && s.def.kind == DefKind::Module {
            self.add_module(s, id, plain);
            return false;
        }
        let mut key = self.instances[id].specialization();
        let mut ports: Vec<_> = s.ifaces.iter().collect();
        ports.sort_by_key(|p| p.0);
        for (port, binding) in ports {
            key.push_str(&format!(" {port}.{:?}", binding.modport));
            for (_, bound) in &binding.elements {
                key.push(':');
                key.push_str(&self.instances[*bound].specialization());
            }
        }
        let n = self.stack.len();
        let def = &self.instances[id].definition;
        let above = &self.stack[..n - 1];
        let same = |st: &InstState| self.instances[st.id].definition == *def;
        if self.endless.contains(def) && above.iter().any(same) {
            self.unique_below(0);
            return true;
        }
        let recursive = n > MAX_DEPTH || above.iter().any(|st| st.key == key);
        if let Some(st) = self.stack.last_mut() {
            st.key = key;
        }
        if recursive {
            if n > MAX_DEPTH {
                let mut seen = HashSet::new();
                let open = self.stack.iter();
                let open = open.map(|st| &self.instances[st.id].definition);
                let again = open.filter(|def| !seen.insert(*def)).cloned();
                self.endless.extend(again);
            }
            let def = &self.instances[id].definition;
            let message = format!("instantiation of '{def}' recurses without end");
            self.diag(Code::RecursiveInst, Some(span), message);
            self.unique_below(0);
        }
        recursive
    }

    fn unused_overrides(&mut self, def: &str) {
        let Some(st) = self.stack.last() else { return };
        let unused: Vec<Override> = st
            .overrides
            .iter()
            .zip(&st.used)
            .filter(|(_, u)| !**u)
            .map(|(o, _)| o.clone())
            .collect();
        let unknown = st.inherited.iter().filter(|(path, ..)| path.len() == 1);
        let unknown = unknown.map(|(path, val, span)| Override {
            name: path.first().cloned(),
            pos: None,
            val: val.clone(),
            span: *span,
        });
        let unused: Vec<Override> = unused.into_iter().chain(unknown).collect();
        if !unused.is_empty() {
            self.this_unique();
        }
        for o in unused {
            if self.is_given(o.span, false) {
                continue;
            }
            match (&o.name, o.pos) {
                (Some(n), _) => self.diag(
                    Code::ParamUnknown,
                    o.span,
                    format!("'{def}' has no parameter '{n}'"),
                ),
                (None, Some(p)) => self.diag(
                    Code::ParamUnknown,
                    o.span,
                    format!("'{def}' has no parameter at position {}", p + 1),
                ),
                _ => {}
            }
        }
    }

    /// Declares the functions, tasks and lets among `nodes`: constant
    /// expressions before them, as in the ports, may call them (LRM 23.8.1).
    fn subroutines(&mut self, env: &Env, nodes: &[SyntaxNode]) {
        for item in nodes {
            let (node, frames) = (item.clone(), env.frames.clone());
            let sym = match item.kind() {
                SyntaxKind::FunctionDecl | SyntaxKind::LetDecl => Sym::Func { node, frames },
                SyntaxKind::TaskDecl => Sym::Task { node, frames },
                _ => continue,
            };
            self.has_lets |= item.kind() == SyntaxKind::LetDecl;
            if let Some(n) = ast::name_of(item) {
                self.define(env, n, sym);
            }
        }
    }

    /// Walks the items of one scope in order. The caller has declared the
    /// subroutines and defparams of a module body.
    pub fn items(&mut self, env: &Env, nodes: Vec<SyntaxNode>, top: bool) {
        let nodes = flatten_regions(nodes);
        if !top {
            self.subroutines(env, &nodes);
            self.prescan_defparams(env, &nodes);
        }
        let declared = ScopeNames::new(&nodes);
        let mut construct = 0;
        let mut seen = 0;
        for (i, item) in nodes.iter().enumerate() {
            self.expansions = 0;
            if top && is_generate(item.kind()) {
                self.assigned_nets(env, &nodes[seen..i], |n| declared.contains(n));
                seen = i;
            }
            match item.kind() {
                SyntaxKind::ParamDecl => self.param_decl(env, item, top, false),
                SyntaxKind::SpecifyBlock => {
                    for specparams in ast::children(item, SyntaxKind::ParamDecl) {
                        self.param_decl(env, &specparams, top, false);
                    }
                }
                SyntaxKind::TypedefDecl => self.typedef(env, item),
                SyntaxKind::NettypeDecl => self.nettype(env, item),
                SyntaxKind::FunctionDecl => {
                    self.void_return(item);
                    self.repetitions(env, item);
                }
                SyntaxKind::TaskDecl => self.repetitions(env, item),
                SyntaxKind::ImportDecl => self.import(env, item, &declared),
                SyntaxKind::DataDecl | SyntaxKind::PortDecl if self.is_port_of(item) => {
                    self.interface_ports(env, item);
                }
                SyntaxKind::ExportDecl => self.export(env, item),
                SyntaxKind::DataDecl => self.data_decl(env, item),
                SyntaxKind::NetDecl => self.net_decl(env, item),
                SyntaxKind::PortDecl => self.port_decl(env, item),
                SyntaxKind::ContinuousAssign
                | SyntaxKind::AlwaysConstruct
                | SyntaxKind::InitialConstruct
                | SyntaxKind::FinalConstruct
                | SyntaxKind::GateInstantiation
                | SyntaxKind::NetAlias => self.record(env, item, true),
                SyntaxKind::Instantiation => self.instantiation(env, item),
                SyntaxKind::ModportDecl => {
                    self.modport(env, item);
                    self.record_check(env, item);
                }
                SyntaxKind::LoopGenerate => {
                    construct += 1;
                    self.loop_generate(env, item, construct, &declared);
                }
                SyntaxKind::IfGenerate | SyntaxKind::CaseGenerate => {
                    construct += 1;
                    self.cond_generate(env, item, construct, &declared);
                }
                SyntaxKind::GenerateBlock => self.standalone_block(env, item),
                _ => {}
            }
            if matches!(
                item.kind(),
                SyntaxKind::ParamDecl
                    | SyntaxKind::TypedefDecl
                    | SyntaxKind::FunctionDecl
                    | SyntaxKind::TaskDecl
                    | SyntaxKind::LetDecl
                    | SyntaxKind::ImportDecl
            ) {
                self.record_block_decl(env, item);
            }
        }
        self.forward_typedefs(env, &nodes);
    }

    fn unit_index(&self, node: &SyntaxNode) -> Option<usize> {
        self.roots.get(&node.ancestors().last()?).copied()
    }

    fn record(&mut self, env: &Env, node: &SyntaxNode, check: bool) {
        let Some(st) = self.stack.last_mut() else {
            return;
        };
        let id = st.id;
        if check {
            let env = st.share(env);
            st.checks.push((env, node.clone()));
        }
        if let Some(item) = self.placed(env, node) {
            self.instances[id].items.push(item);
        }
    }

    fn record_block_decl(&mut self, env: &Env, node: &SyntaxNode) {
        let Some(id) = self.current().filter(|_| !env.scope.is_empty()) else {
            return;
        };
        if let Some(item) = self.placed(env, node) {
            self.instances[id].block_decls.push(item);
        }
    }

    fn placed(&self, env: &Env, node: &SyntaxNode) -> Option<Item> {
        let mut consts = BTreeMap::new();
        for &f in env.frames.iter().skip(2) {
            for (name, sym) in &self.frames[f].names {
                if let Sym::Const { value, ty } = sym {
                    let plain = ty.unpacked.is_empty()
                        && ty.members.is_empty()
                        && ty.enum_values.is_empty();
                    let ty = (!plain).then(|| Box::new(Ty::clone(ty)));
                    consts.insert(name.clone(), (Value::clone(value), ty));
                }
            }
        }
        Some(Item {
            node: SyntaxNodePtr::new(node),
            unit: self.unit_index(node)?,
            scope: env.scope_name(),
            consts: consts.into_iter().map(|(n, (v, t))| (n, v, t)).collect(),
        })
    }

    fn prescan_defparams(&mut self, env: &Env, nodes: &[SyntaxNode]) {
        if self.stack.is_empty() {
            return;
        }
        let decls = nodes
            .iter()
            .filter(|n| n.kind() == SyntaxKind::DefparamDecl);
        for a in decls.flat_map(|d| ast::children(d, SyntaxKind::DefparamAssign)) {
            let ex: Vec<SyntaxNode> = ast::exprs(&a).collect();
            let (Some(target), Some(value)) = (ex.first(), ex.get(1)) else {
                continue;
            };
            let span = self.lib.span(&a);
            let message = format!(
                "defparam of '{}' is deprecated; override the parameter in the instantiation",
                ast::text(target)
            );
            self.diag(Code::Defparam, span, message);
            if let Some(st) = self.stack.last_mut() {
                st.defparams.push(Defparam {
                    target: target.clone(),
                    path: None,
                    value: value.clone(),
                    env: env.clone(),
                    span,
                });
            }
        }
    }

    /// Finds the paths of the defparams whose indices are known by now.
    fn defparam_paths(&mut self) {
        let Some(st) = self.stack.last_mut() else {
            return;
        };
        let id = st.id;
        if st.defparams.iter().all(|d| d.path.is_some()) {
            return;
        }
        let mut defparams = std::mem::take(&mut st.defparams);
        for d in defparams.iter_mut().filter(|d| d.path.is_none()) {
            let Some(mut path) = self.defparam_path(&d.env, &d.target) else {
                continue;
            };
            if path.len() > 2 {
                self.this_unique();
            }
            // LRM 23.10.1: or with that of a generate block around the defparam.
            let scope = &d.env.scope;
            if let Some(k) = scope.iter().rposition(|s| *s == path[0]) {
                d.path = Some(scope[..k].iter().cloned().chain(path).collect());
                continue;
            }
            // LRM 23.8: the path can start with the name of this instance.
            let own =
                self.names_itself(&path) || path.len() > 2 && path[0] == self.instances[id].name;
            d.path = Some(if own {
                path.split_off(1)
            } else {
                d.env.scope.iter().cloned().chain(path).collect()
            });
        }
        if let Some(st) = self.stack.last_mut() {
            st.defparams = defparams;
        }
    }

    /// Whether `path` starts with the name of the module being elaborated.
    fn names_itself(&self, path: &[String]) -> bool {
        let (Some(id), [first, _, ..]) = (self.current(), path) else {
            return false;
        };
        let def = &self.instances[id].definition;
        let items = || self.lib.find(def).map(|d| d.node.children().collect());
        first == def
            && items().is_some_and(|n| !declared_names(&flatten_regions(n)).contains(first))
    }

    /// The defparams for the parameter `name` of the module they are in, with
    /// their values.
    fn own_defparams(&mut self, name: &str) -> Inherited {
        let defparams = match self.stack.last_mut() {
            Some(st) if !st.defparams.is_empty() => std::mem::take(&mut st.defparams),
            _ => return Vec::new(),
        };
        let (own, others): (Vec<Defparam>, _) = defparams.into_iter().partition(|d| {
            let path = plain_path(&d.target).unwrap_or_default();
            d.env.scope.is_empty()
                && path.last().is_some_and(|n| n == name)
                && (path.len() == 1 || path.len() == 2 && self.names_itself(&path))
        });
        if let Some(st) = self.stack.last_mut() {
            st.defparams = others;
        }
        let mut found = Vec::new();
        for d in own {
            if let Some(later) = self.undeclared_name(&d.env, &d.value) {
                let message = format!(
                    "defparam of '{}' is not followed, '{later}' is not declared before '{name}'",
                    ast::text(&d.target)
                );
                self.diag(Code::Unfollowed, d.span, message);
                continue;
            }
            found.push((Vec::new(), self.ovr_value(&d.env, &d.value), d.span));
        }
        found
    }

    /// The first plain name in `e` that nothing has declared yet.
    fn undeclared_name(&mut self, env: &Env, e: &SyntaxNode) -> Option<String> {
        let names = e
            .descendants()
            .filter(|n| n.kind() == SyntaxKind::NameExpr)
            .filter_map(|n| match ast::path_segments(&n).as_mut_slice() {
                [name] => Some(std::mem::take(name)),
                _ => None,
            });
        names.into_iter().find(|n| self.lookup(env, n).is_none())
    }

    /// The names of a hierarchical path, with the indices of instance arrays
    /// and generate loops: `g[1]` and `u` of `g[1].u` (LRM 23.10.1).
    fn defparam_path(&mut self, env: &Env, e: &SyntaxNode) -> Option<Vec<String>> {
        let sub: Vec<SyntaxNode> = ast::exprs(e).collect();
        match (e.kind(), sub.as_slice()) {
            (SyntaxKind::NameExpr, _) => Some(ast::path_segments(e)),
            (SyntaxKind::MemberExpr, [base]) => {
                let mut path = self.defparam_path(env, base)?;
                path.push(ast::name_of(e)?);
                Some(path)
            }
            (SyntaxKind::SelectExpr, [base, index]) => {
                let mut path = self.defparam_path(env, base)?;
                let index = self.try_const(env, index)?.as_i64()?;
                path.last_mut()?.push_str(&format!("[{index}]"));
                Some(path)
            }
            _ => None,
        }
    }

    /// Reports the defparams that no instance below has taken.
    fn unused_defparams(&mut self, def: &str) {
        let Some(st) = self.stack.last_mut() else {
            return;
        };
        let own = st.defparams.drain(..);
        let own = own.map(|d| (ast::text(&d.target), d.span, !d.env.scope.is_empty()));
        let handed = st.inherited.drain(..).filter(|(path, ..)| path.len() > 1);
        let handed = handed.map(|(path, _, span)| (path.join("."), span, false));
        let unused: Vec<_> = own.chain(handed).collect();
        for (path, span, in_block) in unused {
            if self.is_given(span, false) {
                continue;
            }
            // LRM 23.10.1: the path can lead into another top module, but not
            // out of a generate block.
            let first = path.split(['.', '[']).next().unwrap_or_default();
            if in_block {
                let message = format!("the generate block has no parameter '{path}'");
                self.diag(Code::ParamUnknown, span, message);
            } else if first != def && self.lib.find(first).is_some() {
                let message =
                    format!("defparam of '{path}' is not followed, it is outside '{def}'");
                self.diag(Code::Unfollowed, span, message);
            } else {
                let message = format!("'{def}' has no parameter '{path}'");
                self.diag(Code::ParamUnknown, span, message);
            }
        }
    }

    /// The value given to the parameter `name`, and the place of the override
    /// among those of the instance.
    fn take_override(&mut self, name: &str, local: bool) -> Option<(OvrVal, Option<usize>)> {
        let own = self.own_defparams(name);
        let def = self
            .current()
            .map(|id| self.instances[id].definition.clone())?;
        let st = self.stack.last_mut()?;
        let (mut taken, others): (Inherited, Inherited) = std::mem::take(&mut st.inherited)
            .into_iter()
            .partition(|(path, ..)| matches!(path.as_slice(), [only] if only == name));
        st.inherited = others;
        taken.extend(own);
        for (_, _, span) in &taken {
            self.is_given(*span, true);
        }
        let last = taken
            .into_iter()
            .max_by_key(|(_, _, span)| self.defparam_order(*span));
        let mut found = None;
        let mut err = None;
        match last {
            Some((_, _, span)) if local => err = Some(span),
            Some((_, val, _)) => found = Some((val, None)),
            None => {}
        }
        let st = self.stack.last_mut()?;
        let pos = if local {
            None
        } else {
            st.positional += 1;
            Some(st.positional - 1)
        };
        let hit = st.overrides.iter().position(|o| match &o.name {
            Some(n) => n == name,
            None => o.pos.is_some() && o.pos == pos,
        });
        if let Some(i) = hit {
            st.used[i] = true;
            if local {
                err = Some(st.overrides[i].span);
            } else if found.is_none() {
                found = Some((st.overrides[i].val.clone(), Some(i)));
            }
        }
        if let Some(span) = err {
            self.this_unique();
            self.diag(
                Code::ParamLocal,
                span,
                format!("cannot override localparam '{name}' of '{def}'"),
            );
        }
        found
    }

    fn param_decl(&mut self, env: &Env, decl: &SyntaxNode, top: bool, in_port_list: bool) {
        let has_port_list = self.stack.last().is_some_and(|s| s.has_port_list);
        let local = ast::has_token(decl, SyntaxKind::KwLocalparam)
            || !top
            || (!in_port_list && has_port_list);
        let is_type = ast::has_token(decl, SyntaxKind::KwType);
        let specparam = ast::has_token(decl, SyntaxKind::KwSpecparam);
        let dt = ast::child(decl, SyntaxKind::DataType);
        let declared = self.param_type(env, dt.as_ref());
        if let (Some(d), Some(t)) = (&dt, &declared.ty) {
            self.enum_consts(env, d, t);
        }
        let record = top && !self.stack.is_empty();
        for pa in ast::children(decl, SyntaxKind::ParamAssign) {
            let Some(name) = ast::name_of(&pa) else {
                continue;
            };
            let span = self.lib.span(&pa);
            let ovr = if record {
                self.take_override(&name, local)
            } else {
                None
            };
            if (record || self.stack.is_empty()) && !specparam {
                self.declare_once(env, &name, &pa);
            }
            if is_type {
                let ty = match ovr {
                    Some((OvrVal::Type(t), _)) => t,
                    _ => self
                        .type_operand(env, &pa)
                        .unwrap_or_else(|| Ty::logic(1, false)),
                };
                self.define(env, name.clone(), Sym::Type(ty.clone().into()));
                if record {
                    self.push_param(name, ParamValue::Type(ty), local, span);
                }
                continue;
            }
            let declared = self.with_dims(env, &pa, declared.clone());
            let (value, ty) = match ovr {
                Some((OvrVal::Value(v, vty), _)) => match &declared.ty {
                    Some(t) => (convert(v, t), t.clone()),
                    None => signed_as(v, vty, declared.signed),
                },
                Some((OvrVal::Written(w), at)) => {
                    let (value, ty) = self.param_value(&w.env, &w.node, &declared);
                    if let Some(at) = at {
                        self.bind_override(at, &declared, &value, &ty);
                    }
                    (value, ty)
                }
                _ => match ast::last_expr(&pa).as_ref() {
                    Some(e) => {
                        self.const_names(env, e, !specparam);
                        self.param_value(env, e, &declared)
                    }
                    None => (Value::Logic(LogicVec::xs(32)), Ty::integer()),
                },
            };
            if let Some(&f) = env.frames.last().filter(|_| specparam) {
                self.specparams.insert((f, name.clone()));
            }
            let sym = Sym::constant(value.clone(), ty.clone());
            self.define(env, name.clone(), sym);
            if record {
                self.push_param(name, ParamValue::Value(value, ty), local, span);
            }
        }
    }

    pub(crate) fn param_type(&mut self, env: &Env, dt: Option<&SyntaxNode>) -> ParamType {
        let Some(d) = dt else {
            return ParamType {
                ty: None,
                signed: None,
            };
        };
        let signed = match (
            ast::has_token(d, SyntaxKind::KwSigned),
            ast::has_token(d, SyntaxKind::KwUnsigned),
        ) {
            (true, _) => Some(true),
            (_, true) => Some(false),
            _ => None,
        };
        let ty = (!is_implicit_signing_only(d)).then(|| self.resolve_type(env, d));
        ParamType { ty, signed }
    }

    /// `declared` with the unpacked dimensions of the parameter `pa`.
    pub(crate) fn with_dims(
        &mut self,
        env: &Env,
        pa: &SyntaxNode,
        mut declared: ParamType,
    ) -> ParamType {
        let dims: Vec<(i64, i64)> = ast::children(pa, SyntaxKind::UnpackedDim)
            .filter_map(|d| self.dim_range(env, &d))
            .collect();
        if !dims.is_empty() {
            let ty = declared.ty.get_or_insert_with(|| Ty::logic(1, false));
            ty.unpacked.splice(0..0, dims);
        }
        declared
    }

    pub(crate) fn param_value(
        &mut self,
        env: &Env,
        e: &SyntaxNode,
        declared: &ParamType,
    ) -> (Value, Ty) {
        match &declared.ty {
            Some(t) => {
                let span = self.lib.span(e);
                self.shape_check(env, t, e, span);
                (self.constant(|me| me.eval_to(env, e, t)), t.clone())
            }
            None => {
                let (v, t) = self.constant(|me| me.eval_typed(env, e));
                signed_as(v, t, declared.signed)
            }
        }
    }

    fn push_param(&mut self, name: String, value: ParamValue, local: bool, span: Option<Span>) {
        let Some(id) = self.current() else { return };
        let span = span.unwrap_or_else(|| self.own_span(id));
        self.instances[id].params.push(Param {
            name,
            value,
            local,
            span,
        });
    }

    /// The type written as the value of a type parameter assignment or a
    /// type override.
    fn type_operand(&mut self, env: &Env, node: &SyntaxNode) -> Option<Ty> {
        if let Some(dt) = ast::child(node, SyntaxKind::DataType) {
            return Some(self.resolve_type(env, &dt));
        }
        let e = ast::last_expr(node)?;
        self.named_type(env, &e)
    }

    /// Value and type of an expression whose type comes from the value.
    pub fn eval_typed(&mut self, env: &Env, e: &SyntaxNode) -> (Value, Ty) {
        // LRM 6.20.2: an unsized value has at least 32 bits.
        if is_fill(e) {
            let ty = Ty::logic(32, false);
            return (self.eval_to(env, e, &ty), ty);
        }
        let v = self.eval_self(env, e);
        match v {
            Value::Real(_) => (v, Ty::simple(Base::Real, 64, true)),
            // LRM 5.9: a string literal is an unsigned packed value of 8 bits
            // a character. The value stays text for cells that take strings.
            Value::Str(ref s) if is_string_literal(e) => {
                let width = crate::eval::string_bits(s).width();
                (v, Ty::logic(width, false))
            }
            Value::Str(_) => (v, string_ty()),
            Value::Array(_) => {
                let ty = self.expr_ty(env, e).unwrap_or_else(|| Ty::logic(1, false));
                (v, ty)
            }
            Value::Logic(ref l) => {
                let ty = match self.expr_ty(env, e) {
                    Some(t)
                        if t.is_integral() && t.unpacked.is_empty() && t.width() == l.width() =>
                    {
                        t
                    }
                    _ => Ty::logic(l.width(), l.is_signed()),
                };
                (v, ty)
            }
        }
    }

    fn nettype(&mut self, env: &Env, node: &SyntaxNode) {
        let Some(name) = ast::name_of(node) else {
            return;
        };
        let Some(dt) = ast::child(node, SyntaxKind::DataType) else {
            return;
        };
        let mut ty = self.resolve_type(env, &dt);
        let qualified = format!("{}{name}", env.type_prefix);
        ty.name = Some(qualified.clone());
        self.nettypes.insert(qualified);
        self.define(env, name, Sym::Type(ty.into()));
    }

    fn typedef(&mut self, env: &Env, node: &SyntaxNode) {
        let Some(name) = ast::name_of(node) else {
            return;
        };
        let Some(dt) = ast::child(node, SyntaxKind::DataType) else {
            return;
        };
        let ty = self.resolve_type(env, &dt);
        let mut ty = self.with_unpacked(env, node, ty);
        ty.name = Some(format!("{}{name}", env.type_prefix));
        ty.name_dims = ty.unpacked.len() as u32;
        self.enum_consts(env, &dt, &ty);
        self.declare_once(env, &name, node);
        self.define(env, name, Sym::Type(ty.into()));
    }

    /// Reports a parameter or type whose name its scope declares already.
    fn declare_once(&mut self, env: &Env, name: &str, node: &SyntaxNode) {
        let again = match self.stack.is_empty() {
            false => env.locals.is_empty() && self.redeclared(&env.qualify(name), DeclFrom::Data),
            // Files are read as one unit, but often meant as one each.
            true if env.frames == [self.unit] => {
                let file = self.lib.unit_of(node);
                !self.file_names.insert((file, name.to_string()))
            }
            true => false,
        };
        if again {
            let message = format!("'{name}' is already declared in this scope");
            self.diag(Code::Redeclared, self.lib.span(node), message);
        }
    }

    /// Whether an ANSI port has a default value.
    fn has_port_default(&self, def: &Definition, port: &str) -> bool {
        let list = ast::child(&def.node, SyntaxKind::PortList);
        let ports = list
            .iter()
            .flat_map(|l| ast::children(l, SyntaxKind::AnsiPort));
        let mut found = ports.filter(|p| ast::name_of(p).as_deref() == Some(port));
        found.any(|p| ast::has_token(&p, SyntaxKind::Eq))
    }

    pub fn enum_consts(&mut self, env: &Env, dt: &SyntaxNode, ty: &Ty) {
        if ast::child(dt, SyntaxKind::EnumType).is_none() {
            return;
        }
        let mut elem = ty.clone();
        elem.unpacked.clear();
        let elem = Rc::new(elem);
        for (n, v) in ty.enum_values.iter() {
            let sym = Sym::constant(Value::Logic(v.clone()), elem.clone());
            self.define(env, n.clone(), sym);
        }
    }

    pub(crate) fn with_unpacked(&mut self, env: &Env, node: &SyntaxNode, mut ty: Ty) -> Ty {
        // LRM 7.4.4: these dimensions are outside those of the type itself.
        let mut dims = Vec::new();
        for d in ast::children(node, SyntaxKind::UnpackedDim) {
            match self.dim_range(env, &d) {
                Some(r) => dims.push(r),
                None => ty.resizable = true,
            }
        }
        ty.unpacked.splice(0..0, dims);
        ty
    }

    fn data_decl(&mut self, env: &Env, node: &SyntaxNode) {
        let dt = ast::child(node, SyntaxKind::DataType);
        let ty = match &dt {
            Some(d) => self.resolve_type(env, d),
            None => Ty::logic(1, false),
        };
        if let Some(d) = &dt {
            self.enum_consts(env, d, &ty);
        }
        let attributes = self.attributes(env, &ast::attributes(node));
        for d in ast::children(node, SyntaxKind::Declarator) {
            let Some(name) = ast::name_of(&d) else {
                continue;
            };
            let t = self.with_unpacked(env, &d, ty.clone());
            // LRM 6.20.6: a constant variable of a package keeps its value.
            if self.stack.is_empty() && ast::has_token(node, SyntaxKind::KwConst) {
                if let Some(x) = ast::last_expr(&d).as_ref() {
                    let value = self.eval_to(env, x, &t);
                    self.define(env, name, Sym::constant(value, t));
                    continue;
                }
            }
            let span = self.lib.span(&d);
            let (kind, from) = match &ty.name {
                Some(n) if self.nettypes.contains(n) => (SignalKind::Net, DeclFrom::Net),
                _ => (SignalKind::Var, DeclFrom::Data),
            };
            let starts = kind == SignalKind::Var && t.has_defaults();
            self.declare_signal(env, &name, kind, t, span, from);
            self.annotate(env, &name, &attributes);
            if ast::has_expr(&d) {
                self.record(env, &d, true);
            } else if starts {
                self.record_check(env, &d);
            }
        }
    }

    fn net_decl(&mut self, env: &Env, node: &SyntaxNode) {
        let dt = ast::child(node, SyntaxKind::DataType);
        let ty = match &dt {
            Some(d) => self.resolve_type(env, d),
            None => Ty::logic(1, false),
        };
        self.net_strength(node, &[SyntaxKind::KwTrireg]);
        let attributes = self.attributes(env, &ast::attributes(node));
        for d in ast::children(node, SyntaxKind::Declarator) {
            let Some(name) = ast::name_of(&d) else {
                continue;
            };
            let t = self.with_unpacked(env, &d, ty.clone());
            let span = self.lib.span(&d);
            self.declare_signal(env, &name, SignalKind::Net, t, span, DeclFrom::Net);
            self.annotate(env, &name, &attributes);
            self.note_wired(env, &name, wired_of(node));
            let of_port = pull(&d).filter(|_| self.is_input(env, &name));
            self.note_pull(&name, of_port);
            let pull = pull(&d).filter(|_| of_port.is_none());
            if ast::has_expr(&d) || supply(&d).or(pull).is_some() {
                self.record(env, &d, true);
            }
        }
    }

    fn is_input(&self, env: &Env, name: &str) -> bool {
        let ports = self.stack.last().filter(|_| env.scope.is_empty());
        ports.is_some_and(|st| st.port_dirs.get(name) == Some(&Direction::In))
    }

    /// Reports a declaration whose net type, one of `kinds`, gives the net a
    /// value while nothing drives it.
    fn net_strength(&mut self, node: &SyntaxNode, kinds: &[SyntaxKind]) {
        let Some(t) = kinds.iter().find_map(|k| ast::token(node, *k)) else {
            return;
        };
        self.undriven_value(t.text(), self.lib.span(node));
    }

    pub(crate) fn undriven_value(&mut self, net: &str, span: Option<Span>) {
        let message =
            format!("'{net}' is not followed, the value while nothing drives it is unknown");
        self.diag(Code::Unfollowed, span, message);
    }

    fn note_pull(&mut self, port: &str, pull: Option<bool>) {
        if let (Some(high), Some(id)) = (pull, self.current()) {
            let pulled = &mut self.instances[id].pulled_ports;
            pulled.push((port.to_string(), high));
        }
    }

    fn port_decl(&mut self, env: &Env, node: &SyntaxNode) {
        let dir = direction_of(node).unwrap_or(Direction::InOut);
        let pull = pull_type(node).filter(|_| dir == Direction::In);
        if pull.is_none() {
            self.net_strength(node, PULLED_PORT);
        }
        let net = has_net_type(node);
        let var = ast::has_token(node, SyntaxKind::KwVar);
        let dt = ast::child(node, SyntaxKind::DataType);
        let explicit = dt.as_ref().is_some_and(is_explicit_type);
        let ty = match &dt {
            Some(d) => self.resolve_type(env, d),
            None => Ty::logic(1, false),
        };
        let kind = port_kind(dir, net, var, explicit);
        let attributes = self.attributes(env, &ast::attributes(node));
        for d in ast::children(node, SyntaxKind::Declarator) {
            let Some(name) = ast::name_of(&d) else {
                continue;
            };
            let t = self.with_unpacked(env, &d, ty.clone());
            let span = self.lib.span(&d);
            if let Some(st) = self.stack.last_mut() {
                st.port_dirs.insert(name.clone(), dir);
            }
            self.declare_signal(env, &name, kind, t, span, DeclFrom::Port);
            self.annotate(env, &name, &attributes);
            self.note_wired(env, &name, wired_of(node));
            self.note_pull(&name, pull);
            if ast::has_expr(&d) {
                self.record(env, &d, true);
            }
        }
    }

    /// The attributes in `nodes`: of several with one name the last counts
    /// (LRM 5.12), and one without a constant value is left out.
    pub(crate) fn attributes(&mut self, env: &Env, nodes: &[SyntaxNode]) -> List<Attribute> {
        let mut found: Vec<Attribute> = Vec::new();
        for spec in nodes
            .iter()
            .flat_map(|n| ast::children(n, SyntaxKind::AttrSpec))
        {
            let name = ast::first_token(&spec).map(|t| ast::ident_text(&t));
            let value = match ast::first_expr(&spec).as_ref() {
                Some(e) => self.try_const(env, e),
                None => Some(Value::Logic(LogicVec::ones(1))),
            };
            if let (Some(name), Some(value)) = (name, value) {
                found.retain(|a| a.name != name);
                found.push(Attribute { name, value });
            }
        }
        let mut list = List::default();
        found.into_iter().for_each(|a| list.push(a));
        list
    }

    /// Adds attributes to a declared signal.
    fn annotate(&mut self, env: &Env, name: &str, attributes: &List<Attribute>) {
        if attributes.is_empty() {
            return;
        }
        let rel = self.signal_name(env, name);
        let index = self.stack.last().and_then(|st| st.signal_index.get(&rel));
        let (Some(&index), Some(id)) = (index, self.current()) else {
            return;
        };
        if let Some(s) = self.instances[id].signals.get_mut(index) {
            let mut all = List::default();
            let replaced = |a: &&Attribute| !attributes.iter().any(|b| a.name == b.name);
            let old = s.attributes.iter().filter(replaced);
            old.chain(attributes).for_each(|a| all.push(a.clone()));
            s.attributes = all;
        }
    }

    pub(crate) fn note_wired(&mut self, env: &Env, name: &str, wired: Option<bool>) {
        let (Some(or), Some(id)) = (wired, self.current()) else {
            return;
        };
        let rel = self.signal_name(env, name);
        let inst = &mut self.instances[id];
        if !inst.wired.iter().any(|(n, _)| *n == rel) {
            inst.wired.push((rel, or));
        }
    }

    /// The name in the instance of a signal declared as `name`.
    fn signal_name(&self, env: &Env, name: &str) -> String {
        match self.current().filter(|_| env.scope.is_empty()) {
            Some(id) => self.instances[id].inner_name(name).to_string(),
            None => env.qualify(name),
        }
    }

    pub fn declare_signal(
        &mut self,
        env: &Env,
        name: &str,
        kind: SignalKind,
        ty: Ty,
        span: Option<Span>,
        from: DeclFrom,
    ) {
        let rel = match from {
            DeclFrom::Header => name.to_string(),
            _ => self.signal_name(env, name),
        };
        let Some(id) = self.current() else {
            self.define(
                env,
                name.to_string(),
                Sym::Signal {
                    ty: ty.into(),
                    id: None,
                },
            );
            return;
        };
        let span = span.unwrap_or_else(|| self.own_span(id));
        if self.redeclared(&rel, from) {
            self.diag(
                Code::Redeclared,
                Some(span),
                format!("'{name}' is already declared in this scope"),
            );
            return;
        }
        let inst = &mut self.instances[id];
        let next = inst.signals.len();
        let index = match self.stack.last_mut() {
            Some(st) => *st.signal_index.entry(rel.clone()).or_insert(next),
            None => next,
        };
        let final_ty = match inst.signals.get_mut(index) {
            Some(s) => {
                match from {
                    DeclFrom::Data => s.kind = SignalKind::Var,
                    DeclFrom::Net => s.kind = SignalKind::Net,
                    DeclFrom::Header | DeclFrom::Port | DeclFrom::AnsiPort | DeclFrom::Implicit => {
                    }
                }
                // LRM 23.2.2.1: both are signed when either declaration is.
                let signed = s.ty.signed || ty.signed;
                if ty.width() > s.ty.width()
                    || (!matches!(from, DeclFrom::Port | DeclFrom::AnsiPort)
                        && ty.width() == s.ty.width())
                {
                    s.ty = ty;
                }
                s.ty.signed = signed;
                s.ty.clone()
            }
            None => {
                inst.signals.push(Signal {
                    name: rel.clone(),
                    kind,
                    ty: ty.clone(),
                    in_block: 0,
                    implicit: from == DeclFrom::Implicit,
                    attributes: List::default(),
                    span,
                });
                ty
            }
        };
        // LRM 23.2.2.1: the module does not see the names of such ports.
        if from == DeclFrom::Header && inst.inner_name(name) != name {
            return;
        }
        let sig = SignalId::new(id, index);
        self.define(
            env,
            name.to_string(),
            Sym::Signal {
                ty: final_ty.into(),
                id: Some(sig),
            },
        );
    }

    /// LRM 6.5, 23.2.2: a name has one declaration, except that a non-ANSI
    /// port declaration may be completed by one net or variable declaration.
    fn redeclared(&mut self, rel: &str, from: DeclFrom) -> bool {
        const PORT: u8 = 1;
        const ANSI: u8 = 2;
        const BODY: u8 = 4;
        let Some(st) = self.stack.last_mut() else {
            return false;
        };
        let seen = st.decls.entry(rel.to_string()).or_insert(0);
        let (clash, bit) = match from {
            DeclFrom::Header | DeclFrom::Port => (*seen & (PORT | ANSI) != 0, PORT),
            DeclFrom::AnsiPort => (*seen != 0, ANSI),
            DeclFrom::Data | DeclFrom::Net => (*seen & (BODY | ANSI) != 0, BODY),
            DeclFrom::Implicit => (false, 0),
        };
        *seen |= bit;
        clash
    }

    fn add_port(
        &mut self,
        name: String,
        direction: Direction,
        ty: Option<Ty>,
        attributes: List<Attribute>,
        span: Option<Span>,
    ) {
        let Some(id) = self.current() else { return };
        let span = span.unwrap_or_else(|| self.own_span(id));
        self.instances[id].ports.push(Port {
            name,
            direction,
            ty,
            attributes,
            span,
        });
    }

    fn ansi_ports(&mut self, env: &Env, list: &SyntaxNode) {
        let mut prev: Option<(Direction, SignalKind, Ty)> = None;
        let (mut last_wired, mut last_pull) = (None, None);
        for p in ast::children(list, SyntaxKind::AnsiPort) {
            let Some(name) = ast::name_of(&p) else {
                continue;
            };
            let span = self.lib.span(&p);
            let nodes: Vec<SyntaxNode> = ast::children(&p, SyntaxKind::Attribute).collect();
            let attributes = self.attributes(env, &nodes);
            if let Some((_, modport)) = self.iface_port_type(&p) {
                self.interface_port(env, &p, &name, modport);
                self.add_port(name, Direction::Interface, None, attributes, span);
                prev = None;
                continue;
            }
            let dir = direction_of(&p);
            let net = has_net_type(&p);
            let var = ast::has_token(&p, SyntaxKind::KwVar);
            let dt = ast::child(&p, SyntaxKind::DataType);
            let inherits = dir.is_none() && !net && !var && dt.is_none();
            if !inherits {
                last_wired = wired_of(&p);
                last_pull = pull_type(&p);
            }
            let (dir, kind, ty) = match (&prev, inherits) {
                (Some(prev), true) => prev.clone(),
                _ => {
                    let dir = dir
                        .or(prev.as_ref().map(|p| p.0))
                        .unwrap_or(Direction::InOut);
                    let ty = match &dt {
                        Some(d) => self.resolve_type(env, d),
                        None => Ty::logic(1, false),
                    };
                    let explicit = dt.as_ref().is_some_and(is_explicit_type);
                    (dir, port_kind(dir, net, var, explicit), ty)
                }
            };
            if let Some(d) = &dt {
                self.enum_consts(env, d, &ty);
            }
            prev = Some((dir, kind, ty.clone()));
            let ty = self.with_unpacked(env, &p, ty);
            self.declare_signal(env, &name, kind, ty.clone(), span, DeclFrom::AnsiPort);
            self.annotate(env, &name, &attributes);
            self.note_wired(env, &name, last_wired);
            match last_pull.filter(|_| dir == Direction::In) {
                None => self.net_strength(&p, PULLED_PORT),
                pull => self.note_pull(&name, pull),
            }
            let default = ast::last_expr(&p);
            if default.is_some() && dir != Direction::In {
                self.record(env, &p, true);
            } else if kind == SignalKind::Var && dir == Direction::Out && ty.has_defaults() {
                self.record_check(env, &p);
            }
            if let (Some(x), Direction::In, Some(id)) = (default, dir, self.current()) {
                if let Some(value) = flatten(&self.constant(|me| me.eval_to(env, &x, &ty))) {
                    let defaults = &mut self.instances[id].port_defaults;
                    defaults.push((name.clone(), value));
                }
            }
            self.add_port(name, dir, Some(ty), attributes, span);
        }
    }

    fn non_ansi_list(&mut self, list: &SyntaxNode, declared: &ScopeNames) {
        let ports = ast::listed_ports(list);
        let names: HashSet<&str> = ports.iter().map(|(name, ..)| name.as_str()).collect();
        let taken = |n: &str| declared.contains(n) || names.contains(n);
        let joining = ports.iter().filter(|(_, inner, _)| inner.is_some());
        let joining: BTreeSet<&str> = joining.map(|(name, ..)| name.as_str()).collect();
        let mut inner_names = List::default();
        for name in joining {
            let mut inner = format!("{name}$inner");
            while taken(&inner) {
                inner.push('$');
            }
            inner_names.push((name.to_string(), inner));
        }
        if let Some(st) = self.stack.last_mut() {
            st.port_order = ports;
            self.instances[st.id].inner_names = inner_names;
        }
    }

    fn finish_ports(&mut self, env: &Env) {
        let Some(st) = self.stack.last() else { return };
        let order = st.port_order.clone();
        let dirs = st.port_dirs.clone();
        let id = st.id;
        for (name, inner, node) in order {
            // An empty port has no text of its own.
            let module = self.instances[id].definition_span;
            let span = self.lib.span(&node).or(module);
            if let Some(x) = &inner {
                if self.linked_port(env, &name, &node, x, &dirs) {
                    continue;
                }
            }
            let dir = dirs.get(&name).filter(|_| inner.is_none());
            let dir = dir.copied().unwrap_or(Direction::InOut);
            if dir == Direction::Interface {
                self.add_port(name, dir, None, List::default(), span);
                continue;
            }
            let signal = self.instances[id].signal(&name);
            let attributes = signal.map_or(List::default(), |s| s.attributes.clone());
            let ty = match signal {
                Some(s) => s.ty.clone(),
                None => {
                    let width = inner.as_ref().map_or(1, |x| self.shape(env, x).width);
                    let ty = Ty::logic(width.max(1), false);
                    let (kind, from) = (SignalKind::Net, DeclFrom::Header);
                    self.declare_signal(env, &name, kind, ty.clone(), span, from);
                    ty
                }
            };
            self.add_port(name, dir, Some(ty), attributes, span);
        }
        self.pulls_behind_ports(id);
    }

    /// Reports and drops the pulls of declared ports that are only part of a
    /// port of the header.
    fn pulls_behind_ports(&mut self, id: InstanceId) {
        for (name, high) in std::mem::take(&mut self.instances[id].pulled_ports).iter() {
            let inst = &mut self.instances[id];
            let inner = inst.inner_name(name);
            if inner == name && inst.port(name).is_some() {
                inst.pulled_ports.push((name.clone(), *high));
                continue;
            }
            let span = inst.signal(inner).map(|s| s.span);
            self.undriven_value(pull_name(*high), span);
        }
    }

    /// A port that stands for the expression `inner` over declared ports: a
    /// net of its own, which an assignment joins with them. False when that
    /// is not possible, which is reported.
    fn linked_port(
        &mut self,
        env: &Env,
        name: &str,
        node: &SyntaxNode,
        inner: &SyntaxNode,
        dirs: &HashMap<String, Direction>,
    ) -> bool {
        let span = self.lib.span(node);
        let mut found = Vec::new();
        let mut names = Vec::new();
        let mut open = vec![inner.clone()];
        while let Some(e) = open.pop() {
            match e.kind() {
                SyntaxKind::ConcatExpr => open.extend(ast::exprs(&e)),
                SyntaxKind::SelectExpr => open.extend(ast::first_expr(&e)),
                _ => {
                    let name = ast::path_segments(&e).pop().unwrap_or_default();
                    found.push(dirs.get(&name).copied().unwrap_or(Direction::InOut));
                    names.push(name);
                }
            }
        }
        let known = |d: &Direction| matches!(d, Direction::In | Direction::Out | Direction::InOut);
        let dir = match found.first() {
            Some(&d) if found.iter().all(|x| *x == d) => Some(d),
            Some(_) => Some(Direction::InOut),
            None => None,
        };
        let dir = dir.filter(|_| found.iter().all(known));
        let of = self.current().map(|id| &self.instances[id]);
        let taken = of.is_some_and(|i| i.signal(name).is_some());
        let is_net = |n: &String| {
            let signal = of.and_then(|i| i.signal(i.inner_name(n)));
            signal.is_some_and(|s| s.kind == SignalKind::Net && s.ty.unpacked.is_empty())
        };
        let possible = dir != Some(Direction::InOut) || names.iter().all(is_net);
        let Some(dir) = dir.filter(|_| !taken && possible) else {
            let message = format!(
                "port expression of '{name}' is not followed, its signals are not connected"
            );
            self.diag(Code::Unfollowed, span, message);
            return false;
        };
        let whole = Some(inner).filter(|e| e.kind() == SyntaxKind::NameExpr);
        let ty = whole.and_then(|e| self.expr_ty(env, e));
        let mut ty = ty.unwrap_or_else(|| Ty::logic(self.shape(env, inner).width.max(1), false));
        if ty.base == Base::Reg {
            // LRM 6.7.1: a net is not declared with `reg`.
            ty.base = Base::Logic;
        }
        let (kind, from) = (SignalKind::Net, DeclFrom::Header);
        self.declare_signal(env, name, kind, ty.clone(), span, from);
        self.add_port(name.to_string(), dir, Some(ty), List::default(), span);
        self.record(env, node, true);
        true
    }

    fn add_scope(&mut self, env: &Env, node: &SyntaxNode) {
        let Some(id) = self.current() else { return };
        if let Some(&frame) = env.frames.last() {
            self.block_scopes.insert(frame, (id, env.scope_name()));
        }
        let span = self.lib.span(node);
        let span = span.unwrap_or_else(|| self.own_span(id));
        self.instances[id].scopes.push(Scope {
            name: env.scope_name(),
            span,
        });
    }

    /// `genblk<n>`, with zeros inserted until it clashes with no name
    /// declared in the scope (LRM 27.6), in a module header or in `declared`.
    fn genblk(&self, env: &Env, n: usize, declared: &ScopeNames) -> String {
        let header = env.frames.last().map(|&f| &self.frames[f].names);
        let taken = |name: &String| {
            declared.contains(name) || header.is_some_and(|names| names.contains_key(name))
        };
        let mut zeros = String::new();
        loop {
            let name = format!("genblk{zeros}{n}");
            if !taken(&name) {
                return name;
            }
            zeros.push('0');
        }
    }

    fn loop_generate(&mut self, env: &Env, node: &SyntaxNode, n: usize, declared: &ScopeNames) {
        let Some(init) = ast::child(node, SyntaxKind::GenvarInit) else {
            return;
        };
        let Some(gv) = ast::name_of(&init) else {
            return;
        };
        let Some(first) = ast::first_expr(&init)
            .as_ref()
            .and_then(|e| self.constant(|me| me.eval_self(env, e)).as_i64())
        else {
            return;
        };
        let direct: Vec<SyntaxNode> = node.children().collect();
        let cond = direct
            .iter()
            .find(|c| {
                ast::is_expr(c.kind())
                    && !matches!(c.kind(), SyntaxKind::IncDecExpr | SyntaxKind::AssignExpr)
            })
            .cloned();
        let step = direct
            .iter()
            .find(|c| matches!(c.kind(), SyntaxKind::IncDecExpr | SyntaxKind::AssignExpr))
            .cloned();
        let body = direct
            .iter()
            .find(|c| {
                !ast::is_expr(c.kind())
                    && !matches!(c.kind(), SyntaxKind::GenvarInit | SyntaxKind::Attribute)
            })
            .cloned();
        let label = body
            .as_ref()
            .filter(|b| b.kind() == SyntaxKind::GenerateBlock)
            .and_then(ast::name_of);
        let named = label.is_some();
        let base = label.unwrap_or_else(|| self.genblk(env, n, declared));
        let span = self.lib.span(node);
        let values = if self.runaway_loops.contains(node) {
            Some(Vec::new())
        } else {
            self.genvar_values(env, &gv, first, cond.as_ref(), step.as_ref(), span)
        };
        if values.is_none() {
            self.runaway_loops.insert(node.clone());
            self.diag(
                Code::ElabLimit,
                span,
                format!("generate loop runs more than {MAX_ITERATIONS} iterations"),
            );
        }
        let mut blocks = Vec::new();
        for val in values.unwrap_or_default() {
            if !self.room_for(1, span) {
                break;
            }
            self.loop_blocks += 1;
            let frame = self.new_frame();
            self.frames[frame].names.insert(gv.clone(), genvar(val));
            let mut block_env = env.clone();
            block_env.frames.push(frame);
            block_env.scope.push(format!("{base}[{val}]"));
            self.add_scope(&block_env, node);
            if let Some(b) = &body {
                self.items(&block_env, block_items(b), false);
            }
            blocks.push((val, frame, block_env.scope_name()));
        }
        self.define_block(env, base, named, Sym::GenArray(Rc::new(blocks)));
    }

    /// The values a loop generate runs with; `None` over the iteration limit.
    fn genvar_values(
        &mut self,
        env: &Env,
        gv: &str,
        first: i64,
        cond: Option<&SyntaxNode>,
        step: Option<&SyntaxNode>,
        span: Option<Span>,
    ) -> Option<Vec<i64>> {
        let mut values = Vec::new();
        let Some(cond) = cond else {
            return Some(values);
        };
        let mut seen = HashSet::new();
        let frame = self.new_frame();
        let mut iter_env = env.clone();
        iter_env.frames.push(frame);
        let mut next = Some(first);
        while let Some(val) = next {
            // LRM 27.4: a genvar has each value once.
            if !seen.insert(val) {
                let message = format!("genvar '{gv}' has the value {val} more than once");
                self.diag(Code::GenvarRepeat, span, message);
                break;
            }
            self.frames[frame].names.insert(gv.to_string(), genvar(val));
            let holds = self.constant(|me| truth(&me.eval_self(&iter_env, cond)));
            if holds != Some(true) {
                break;
            }
            if values.len() == MAX_ITERATIONS {
                return None;
            }
            values.push(val);
            let Some(step) = step else { break };
            let mut locals = Frame::default();
            locals.names.insert(gv.to_string(), genvar(val));
            let mut step_env = iter_env.clone();
            step_env.locals.push(locals);
            self.constant(|me| me.step(&mut step_env, step));
            next = match step_env.locals.last().and_then(|f| f.names.get(gv)) {
                Some(Sym::Const { value, .. }) => value.as_i64(),
                _ => None,
            };
        }
        Some(values)
    }

    fn select_branch(&mut self, env: &Env, node: &SyntaxNode) -> Option<SyntaxNode> {
        match node.kind() {
            SyntaxKind::IfGenerate => {
                let cond = node.children().find(|c| ast::is_expr(c.kind()))?;
                let branches: Vec<SyntaxNode> = node
                    .children()
                    .filter(|c| !ast::is_expr(c.kind()) && c.kind() != SyntaxKind::Attribute)
                    .collect();
                if truth(&self.eval_self(env, &cond)) == Some(true) {
                    branches.first().cloned()
                } else {
                    branches.get(1).cloned()
                }
            }
            SyntaxKind::CaseGenerate => {
                let sel = node.children().find(|c| ast::is_expr(c.kind()))?;
                let labels =
                    ast::children(node, SyntaxKind::CaseGenerateItem).flat_map(|i| ast::exprs(&i));
                let selector = self.case_selector(env, &sel, labels);
                let mut default = None;
                for item in ast::children(node, SyntaxKind::CaseGenerateItem) {
                    let body = item.children().find(|c| !ast::is_expr(c.kind()));
                    if ast::has_token(&item, SyntaxKind::KwDefault) {
                        default = body;
                        continue;
                    }
                    for e in ast::exprs(&item) {
                        if self.case_hit(env, &selector, &e, CaseKind::Case) {
                            return body;
                        }
                    }
                }
                default
            }
            _ => None,
        }
    }

    fn cond_generate(&mut self, env: &Env, node: &SyntaxNode, n: usize, declared: &ScopeNames) {
        let mut select = |node: &SyntaxNode| {
            let branch = self.constant(|me| me.select_branch(env, node));
            branch.map(|b| bare_branch(&b))
        };
        let mut chosen = select(node);
        while let Some(c) = &chosen {
            if matches!(c.kind(), SyntaxKind::IfGenerate | SyntaxKind::CaseGenerate) {
                chosen = select(c);
            } else {
                break;
            }
        }
        let Some(b) = chosen else { return };
        let label = (b.kind() == SyntaxKind::GenerateBlock)
            .then(|| ast::name_of(&b))
            .flatten();
        let named = label.is_some();
        let name = label.unwrap_or_else(|| self.genblk(env, n, declared));
        self.enter_block(env, &b, name, named);
    }

    /// LRM 27.6: the name of an unnamed block names nothing in the source, so
    /// it is kept with a space before it.
    fn define_block(&mut self, env: &Env, name: String, named: bool, sym: Sym) {
        let name = if named { name } else { format!(" {name}") };
        self.define(env, name, sym);
    }

    fn enter_block(&mut self, env: &Env, b: &SyntaxNode, name: String, named: bool) {
        let frame = self.new_frame();
        let mut block_env = env.clone();
        block_env.frames.push(frame);
        block_env.scope.push(name.clone());
        self.add_scope(&block_env, b);
        self.items(&block_env, block_items(b), false);
        self.define_block(env, name, named, Sym::GenBlock(frame));
    }

    fn standalone_block(&mut self, env: &Env, b: &SyntaxNode) {
        match ast::name_of(b) {
            Some(name) => self.enter_block(env, b, name, true),
            None => self.items(env, block_items(b), false),
        }
    }

    fn instantiation(&mut self, env: &Env, node: &SyntaxNode) {
        let Some(tn) = ast::child(node, SyntaxKind::TypeName) else {
            return;
        };
        let Some(def_name) = ast::path_segments(&tn).pop() else {
            return;
        };
        let def = self.lib.find(&def_name).cloned();
        self.record(env, node, false);
        let named = |h: &SyntaxNode| {
            ast::name_of(h).is_some() || ast::child(h, SyntaxKind::ArgList).is_none()
        };
        for hier in ast::children(node, SyntaxKind::HierInstance) {
            let known = def.is_some() || self.opts.blackbox_unknown;
            match &def {
                Some(d) if d.kind == DefKind::Primitive => self.record_check(env, &hier),
                _ if known && !named(&hier) => {
                    let span = self.lib.span(&tn);
                    self.diag(
                        Code::InstanceName,
                        span,
                        format!("instance of '{def_name}' has no name"),
                    );
                    self.record_check(env, &hier);
                }
                Some(d) if d.kind == DefKind::Interface => self.spawn(env, node, &hier, d),
                Some(d) if d.kind == DefKind::Module => {
                    if let Some(st) = self.stack.last_mut() {
                        let env = st.share(env);
                        st.pending.push(Pending {
                            env,
                            inst: node.clone(),
                            hier: hier.clone(),
                            def: d.clone(),
                        });
                    }
                }
                // A `program` is skipped, and its instances with it.
                _ if self.is_opaque(&def_name) => {}
                _ => {
                    if self.opts.blackbox_unknown {
                        self.blackbox(env, node, &def_name, &hier);
                    } else {
                        let span = self.lib.span(&tn);
                        self.diag(
                            Code::UnknownModule,
                            span,
                            format!("unknown module '{def_name}'"),
                        );
                        if let Some(name) = ast::name_of(&hier) {
                            let indices = self.array_indices(env, &hier);
                            for (_, name) in element_names(&name, indices) {
                                self.defparams_for(env, &name);
                            }
                        }
                    }
                    self.record_check(env, &hier);
                }
            }
        }
    }

    fn record_check(&mut self, env: &Env, node: &SyntaxNode) {
        if let Some(st) = self.stack.last_mut() {
            let env = st.share(env);
            st.checks.push((env, node.clone()));
        }
    }

    /// Index tuples of an instance array in instance order: each dimension
    /// from its left bound to its right, the leftmost dimension outermost.
    /// Empty for one over the size limit (slang's limit).
    pub(crate) fn array_indices(&mut self, env: &Env, hier: &SyntaxNode) -> Option<Vec<Vec<i64>>> {
        let dims: Vec<SyntaxNode> = ast::children(hier, SyntaxKind::UnpackedDim).collect();
        let first = dims.first()?;
        let mut ranges = Vec::new();
        for d in &dims {
            ranges.push(self.dim_range(env, d)?);
        }
        let size = ranges.iter().fold(1u64, |n, (l, r)| {
            n.saturating_mul(l.abs_diff(*r).saturating_add(1))
        });
        if size > MAX_ITERATIONS as u64 {
            let span = self.lib.span(first);
            let dims: String = ranges.iter().map(|(l, r)| format!("[{l}:{r}]")).collect();
            self.diag(
                Code::ElabLimit,
                span,
                format!("instance array {dims} has {size} elements, more than {MAX_ITERATIONS}"),
            );
            return Some(Vec::new());
        }
        let mut out: Vec<Vec<i64>> = vec![Vec::new()];
        for (l, r) in ranges {
            let step: Vec<i64> = if l <= r {
                (l..=r).collect()
            } else {
                (r..=l).rev().collect()
            };
            out = out
                .into_iter()
                .flat_map(|p| {
                    step.iter().map(move |i| {
                        let mut q = p.clone();
                        q.push(*i);
                        q
                    })
                })
                .collect();
        }
        Some(out)
    }

    fn max_instances(&self) -> usize {
        self.opts.max_instances.unwrap_or(MAX_INSTANCES)
    }

    /// Whether `n` more instances or loop generate blocks fit the design's
    /// budget; reports once when they do not.
    fn room_for(&mut self, n: usize, span: Option<Span>) -> bool {
        let max = self.max_instances();
        let used = self.instances.len().saturating_add(self.loop_blocks);
        if used.saturating_add(n) <= max {
            return true;
        }
        if !self.instance_limit_reported {
            self.instance_limit_reported = true;
            self.diag(
                Code::ElabLimit,
                span,
                format!(
                    "design has more than {max} instances and generate blocks; later ones are not elaborated"
                ),
            );
        }
        false
    }

    /// The value a black box is given, of the type that the value has.
    fn given_value(&mut self, value: OvrVal) -> Option<ParamValue> {
        match value {
            OvrVal::Value(value, ty) => Some(ParamValue::Value(value, ty)),
            OvrVal::Written(w) => {
                let (value, ty) = self.constant(|me| me.eval_typed(&w.env, &w.node));
                Some(ParamValue::Value(value, ty))
            }
            OvrVal::Type(ty) => Some(ParamValue::Type(ty)),
            OvrVal::Empty => None,
        }
    }

    fn blackbox(&mut self, env: &Env, inst: &SyntaxNode, def_name: &str, hier: &SyntaxNode) {
        let Some(parent) = self.current() else { return };
        let Some(name) = ast::name_of(hier) else {
            return;
        };
        let span = self.lib.span(hier);
        let overrides = match ast::child(inst, SyntaxKind::ParamValueAssign) {
            Some(p) => self.overrides(env, &p),
            None => Vec::new(),
        };
        let around = self.instances[parent].span;
        // Unnamed values are named by position as Yosys's own frontend does.
        let mut params: Vec<Param> = Vec::new();
        for o in overrides {
            let name = o.name.or_else(|| Some(format!("${}", o.pos? + 1)));
            if let (Some(name), Some(value)) = (name, self.given_value(o.val)) {
                set_param(&mut params, name, value, o.span.or(span).unwrap_or(around));
            }
        }
        if self.blackboxed.insert(def_name.to_string()) {
            self.diag(
                Code::Blackbox,
                span,
                format!("undefined module '{def_name}' is treated as a black box"),
            );
        }
        let names = element_names(&name, self.array_indices(env, hier));
        if !self.room_for(names.len(), span) {
            return;
        }
        let attributes = self.attributes(env, &ast::attributes(inst));
        let mut ids = Vec::new();
        for (i, n) in names {
            let mut params = params.clone();
            for (path, value, at) in self.defparams_for(env, &n) {
                if let ([name], Some(value)) = (path.as_slice(), self.given_value(value)) {
                    set_param(&mut params, name.clone(), value, at.unwrap_or(around));
                }
            }
            let path = format!("{}.{}", self.instances[parent].path, env.qualify(&n));
            let span = span.unwrap_or(self.instances[parent].span);
            let id = self.instances.alloc(Instance::new(
                n,
                path,
                def_name.to_string(),
                InstanceKind::Blackbox,
                Some(parent),
                span,
            ));
            for p in params {
                self.instances[id].params.push(p);
            }
            self.instances[id].attributes = attributes.clone();
            self.instances[parent].children.push(id);
            ids.push((i, id));
        }
        let all: Vec<InstanceId> = ids.iter().map(|(_, id)| *id).collect();
        if let Some(st) = self.stack.last_mut() {
            let env = st.share(env);
            st.blackboxes.push((env, hier.clone(), all));
        }
        self.define_instances(env, name, ids);
    }

    fn define_instances(
        &mut self,
        env: &Env,
        name: String,
        ids: Vec<(Option<Vec<i64>>, InstanceId)>,
    ) {
        match ids.as_slice() {
            [(None, id)] => self.define(env, name, Sym::Instance(*id)),
            _ => {
                let v = ids
                    .into_iter()
                    .filter_map(|(i, id)| i.map(|i| (i, id)))
                    .collect();
                self.define(env, name, Sym::InstArray(Rc::new(v)));
            }
        }
    }

    fn overrides(&mut self, env: &Env, pva: &SyntaxNode) -> Vec<Override> {
        let mut out = Vec::new();
        let Some(list) = ast::child(pva, SyntaxKind::ArgList) else {
            if let Some(e) = ast::first_expr(pva) {
                let val = self.ovr_value(env, &e);
                out.push(Override {
                    name: None,
                    pos: Some(0),
                    val,
                    span: self.lib.span(&e),
                });
            }
            return out;
        };
        let mut pos = 0;
        for a in list.children() {
            let span = self.lib.span(&a);
            let operand = a
                .children()
                .find(|c| ast::is_expr(c.kind()) || c.kind() == SyntaxKind::DataType);
            let val = match &operand {
                Some(o) => self.ovr_value(env, o),
                None => OvrVal::Empty,
            };
            match a.kind() {
                SyntaxKind::NamedArg => out.push(Override {
                    name: ast::name_of(&a),
                    pos: None,
                    val,
                    span,
                }),
                SyntaxKind::OrderedArg => {
                    out.push(Override {
                        name: None,
                        pos: Some(pos),
                        val,
                        span,
                    });
                    pos += 1;
                }
                _ => {}
            }
        }
        out
    }

    fn ovr_value(&mut self, env: &Env, node: &SyntaxNode) -> OvrVal {
        if node.kind() == SyntaxKind::DataType {
            return OvrVal::Type(self.resolve_type(env, node));
        }
        if let Some(t) = self.named_type(env, node) {
            return OvrVal::Type(t);
        }
        if !needs_type(node) {
            let (v, t) = self.constant(|me| me.eval_typed(env, node));
            return OvrVal::Value(v, t);
        }
        let names = node
            .descendants()
            .filter(|n| matches!(n.kind(), SyntaxKind::NameExpr | SyntaxKind::TypeName));
        let names = names.map(|n| match ast::path_segments(&n).as_slice() {
            [name] => self.lookup(env, name),
            [pkg, name] => self.package_sym(pkg, name),
            _ => None,
        });
        OvrVal::Written(Rc::new(Written {
            names: names.collect(),
            node: node.clone(),
            env: env.clone(),
        }))
    }

    /// The defparams for the child `name` in the scope of `env` and for what
    /// is below it, with their paths from there.
    fn defparams_for(&mut self, env: &Env, name: &str) -> Inherited {
        self.defparam_paths();
        let Some(st) = self.stack.last_mut() else {
            return Vec::new();
        };
        if st.defparams.is_empty() && st.inherited.is_empty() {
            return Vec::new();
        }
        let mut child = env.scope.clone();
        child.push(name.to_string());
        let below = |path: &[String]| path.len() > child.len() && path.starts_with(&child);
        let (own, others) = std::mem::take(&mut st.defparams)
            .into_iter()
            .partition(|d: &Defparam| d.path.as_deref().is_some_and(below));
        st.defparams = others;
        let (mut found, others): (Inherited, Inherited) = std::mem::take(&mut st.inherited)
            .into_iter()
            .partition(|(path, ..)| below(path));
        st.inherited = others;
        let own: Vec<Defparam> = own;
        for d in own {
            let value = self.ovr_value(&d.env, &d.value);
            found.push((d.path.unwrap_or_default(), value, d.span));
        }
        for (path, ..) in &mut found {
            path.drain(..child.len());
        }
        found.sort_by_key(|(_, _, span)| self.defparam_order(*span));
        found
    }

    /// LRM 23.10.1: the last defparam in the source counts, and a value from
    /// outside the design counts more.
    fn defparam_order(&self, span: Option<Span>) -> impl Ord {
        let given = self.given.iter().any(|g| g.span == span);
        (given, span.map(|s| (s.file.index(), s.start)))
    }

    /// Port names of a definition in declaration order.
    pub(crate) fn port_names(def: &Definition) -> Vec<String> {
        if let Some(list) = ast::child(&def.node, SyntaxKind::PortList) {
            return ast::children(&list, SyntaxKind::AnsiPort)
                .filter_map(|p| ast::name_of(&p))
                .collect();
        }
        if let Some(list) = ast::child(&def.node, SyntaxKind::NonAnsiPortList) {
            let ports = ast::listed_ports(&list).into_iter();
            return ports.map(|(name, ..)| name).collect();
        }
        Vec::new()
    }

    fn connections(
        &mut self,
        env: &Env,
        hier: &SyntaxNode,
        def: &Definition,
    ) -> HashMap<String, Conn> {
        let ports = Self::port_names(def);
        let known: HashSet<&String> = ports.iter().collect();
        let mut map = HashMap::new();
        let Some(list) = ast::child(hier, SyntaxKind::ArgList) else {
            return map;
        };
        let mut pos = 0;
        let mut wildcard = false;
        for a in list.children() {
            let span = self.lib.span(&a);
            let expr = ast::first_expr(&a);
            match a.kind() {
                SyntaxKind::NamedArg => {
                    let Some(p) = ast::name_of(&a) else { continue };
                    if !known.contains(&p) {
                        self.diag(
                            Code::PortUnknown,
                            span,
                            format!("port '{p}' does not exist in '{}'", def.name),
                        );
                        continue;
                    }
                    let implicit = !ast::has_token(&a, SyntaxKind::LParen);
                    let conn = Conn {
                        expr,
                        implicit,
                        span,
                    };
                    if map.insert(p.clone(), conn).is_some() {
                        let message = format!("port '{p}' is connected twice");
                        self.diag(Code::PortTwice, span, message);
                    }
                }
                SyntaxKind::OrderedArg => {
                    match ports.get(pos) {
                        // Only `.p()` leaves a port with a default open.
                        Some(p) if expr.is_none() && self.has_port_default(def, p) => {}
                        Some(p) => {
                            map.insert(
                                p.clone(),
                                Conn {
                                    expr,
                                    implicit: false,
                                    span,
                                },
                            );
                        }
                        None => self.diag(
                            Code::PortUnknown,
                            span,
                            format!("'{}' has only {} ports", def.name, ports.len()),
                        ),
                    }
                    pos += 1;
                }
                SyntaxKind::WildcardArg => wildcard = true,
                _ => {}
            }
        }
        if wildcard {
            let span = self.lib.span(hier);
            let list = ast::child(&def.node, SyntaxKind::NonAnsiPortList);
            let listed = list.map(|l| ast::listed_ports(&l)).unwrap_or_default();
            let is_empty = |p: &String| {
                let mut nodes = listed.iter().filter(|(name, ..)| name == p);
                nodes.any(|(.., node)| ast::text(node).trim().is_empty())
            };
            for p in &ports {
                // LRM 23.3.2.4: without a name to connect, a default counts.
                let has_default = || self.has_port_default(def, p);
                if is_empty(p) || has_default() && self.lookup(env, p).is_none() {
                    continue;
                }
                map.entry(p.clone()).or_insert(Conn {
                    expr: None,
                    implicit: true,
                    span,
                });
            }
        }
        map
    }

    fn spawn(&mut self, env: &Env, inst: &SyntaxNode, hier: &SyntaxNode, def: &Definition) {
        let Some(parent) = self.current() else { return };
        let Some(name) = ast::name_of(hier) else {
            return;
        };
        let span = self.lib.span(hier);
        let overrides = match ast::child(inst, SyntaxKind::ParamValueAssign) {
            Some(p) => self.overrides(env, &p),
            None => Vec::new(),
        };
        let conns = self.connections(env, hier, def);
        let (indices, names): (Vec<_>, Vec<_>) =
            element_names(&name, self.array_indices(env, hier))
                .into_iter()
                .unzip();
        if !self.room_for(names.len(), span) {
            return;
        }
        let bound = self.bind_ports(env, hier, def, &conns, &indices);
        let attributes = self.attributes(env, &ast::attributes(inst));
        let mut ids = Vec::new();
        for ((i, n), ifaces) in indices.into_iter().zip(names).zip(&bound) {
            let path = format!("{}.{}", self.instances[parent].path, env.qualify(&n));
            let inherited = self.defparams_for(env, &n);
            let spawn = Spawn {
                def,
                name: n,
                path,
                parent: Some(parent),
                overrides: overrides.clone(),
                ifaces: ifaces.clone(),
                span,
                inherited,
            };
            let id = if self.opts.expand || def.kind == DefKind::Interface {
                self.instantiate(spawn)
            } else {
                self.refer(spawn)
            };
            self.instances[id].attributes = attributes.clone();
            ids.push((i, id));
        }
        let all: Vec<InstanceId> = ids.iter().map(|(_, id)| *id).collect();
        if let (Some(&first), Some(ifaces)) = (all.first(), bound.first()) {
            self.check_sizes(hier, &conns, ifaces, first);
        }
        let connected = Connected {
            hier: hier.clone(),
            name: name.clone(),
            conns,
            bound,
            ids: all,
        };
        self.define_instances(env, name, ids);
        // Interfaces are elaborated before the module instances around them.
        if def.kind == DefKind::Interface || !self.connect(env, &connected) {
            if let Some(st) = self.stack.last_mut() {
                let env = st.share(env);
                st.connections.push((env, connected));
            }
        }
    }
}

/// Inlines `generate ... endgenerate` regions.
fn flatten_regions(nodes: Vec<SyntaxNode>) -> Vec<SyntaxNode> {
    let mut out = Vec::with_capacity(nodes.len());
    for n in nodes {
        if n.kind() == SyntaxKind::GenerateRegion {
            out.extend(flatten_regions(n.children().collect()));
        } else {
            out.push(n);
        }
    }
    out
}

/// A conditional generate branch without `begin` holding only another
/// conditional: an `else if` chain, which opens no scope of its own
/// (LRM 27.5).
fn bare_branch(b: &SyntaxNode) -> SyntaxNode {
    if b.kind() == SyntaxKind::GenerateBlock && !ast::has_token(b, SyntaxKind::KwBegin) {
        let mut kids = b.children().filter(|c| c.kind() != SyntaxKind::Attribute);
        if let (Some(only), None) = (kids.next(), kids.next()) {
            if matches!(
                only.kind(),
                SyntaxKind::IfGenerate | SyntaxKind::CaseGenerate
            ) {
                return only;
            }
        }
    }
    b.clone()
}

fn genvar(val: i64) -> Sym {
    Sym::constant(
        Value::Logic(LogicVec::from_i64(32, val, true)),
        Ty::integer(),
    )
}

fn block_items(b: &SyntaxNode) -> Vec<SyntaxNode> {
    if b.kind() == SyntaxKind::GenerateBlock {
        b.children().collect()
    } else {
        vec![b.clone()]
    }
}

/// Why an integer literal is not what it says: it is too wide or cut to its
/// size.
fn literal_fault(text: &str) -> Option<(Code, String)> {
    let (code, fault) = if literal_too_wide(text) {
        let fault = format!("is wider than {} bits", verilox_const::MAX_WIDTH);
        (Code::BadLiteralSize, fault)
    } else {
        let (value, true) = literal_value(text)? else {
            return None;
        };
        let fault = format!("does not fit in {} bits", value.width());
        (Code::LiteralTrunc, fault)
    };
    let shown = match text.char_indices().nth(40) {
        Some((i, _)) => format!("{}...", &text[..i]),
        None => text.to_string(),
    };
    Some((code, format!("literal {shown} {fault}")))
}

fn declared_names(nodes: &[SyntaxNode]) -> HashSet<String> {
    let mut out = HashSet::new();
    for n in nodes {
        match n.kind() {
            SyntaxKind::ParamDecl => out
                .extend(ast::children(n, SyntaxKind::ParamAssign).filter_map(|a| ast::name_of(&a))),
            SyntaxKind::DataDecl | SyntaxKind::NetDecl | SyntaxKind::PortDecl => out
                .extend(ast::children(n, SyntaxKind::Declarator).filter_map(|d| ast::name_of(&d))),
            SyntaxKind::TypedefDecl
            | SyntaxKind::NettypeDecl
            | SyntaxKind::FunctionDecl
            | SyntaxKind::TaskDecl
            | SyntaxKind::LetDecl => out.extend(ast::name_of(n)),
            SyntaxKind::Instantiation | SyntaxKind::GateInstantiation => {
                out.extend(n.children().filter_map(|h| ast::name_of(&h)))
            }
            SyntaxKind::GenvarDecl => {
                out.extend(ast::children(n, SyntaxKind::Name).filter_map(|n| ast::name_text(&n)))
            }
            SyntaxKind::LoopGenerate => out.extend(
                n.children()
                    .filter(is_generate_block)
                    .filter_map(|b| ast::name_of(&b)),
            ),
            SyntaxKind::IfGenerate | SyntaxKind::CaseGenerate => branch_names(n, &mut out),
            SyntaxKind::GenerateBlock => out.extend(ast::name_of(n)),
            _ => {}
        }
        if let Some(ty) = ast::child(n, SyntaxKind::DataType) {
            let enumerators = ty
                .descendants()
                .filter(|e| e.kind() == SyntaxKind::Enumerator);
            out.extend(enumerators.filter_map(|e| ast::name_of(&e)));
        }
    }
    out
}

fn is_generate_block(n: &SyntaxNode) -> bool {
    n.kind() == SyntaxKind::GenerateBlock
}

/// The names of the blocks that a conditional generate chooses from, those of
/// an `else if` included.
fn branch_names(construct: &SyntaxNode, out: &mut HashSet<String>) {
    let mut todo = vec![construct.clone()];
    while let Some(n) = todo.pop() {
        for c in n.children() {
            match bare_branch(&c) {
                b if is_generate_block(&b) => out.extend(ast::name_of(&b)),
                b if matches!(
                    b.kind(),
                    SyntaxKind::IfGenerate
                        | SyntaxKind::CaseGenerate
                        | SyntaxKind::CaseGenerateItem
                ) =>
                {
                    todo.push(b)
                }
                _ => {}
            }
        }
    }
}

pub(crate) fn direction_of(node: &SyntaxNode) -> Option<Direction> {
    ast::token_kinds(node).find_map(|k| match k {
        SyntaxKind::KwInput => Some(Direction::In),
        SyntaxKind::KwOutput => Some(Direction::Out),
        SyntaxKind::KwInout => Some(Direction::InOut),
        SyntaxKind::KwRef => Some(Direction::Ref),
        _ => None,
    })
}

/// The names of a path without indices.
fn plain_path(e: &SyntaxNode) -> Option<Vec<String>> {
    match e.kind() {
        SyntaxKind::NameExpr => Some(ast::path_segments(e)),
        SyntaxKind::MemberExpr => {
            let mut path = plain_path(&ast::first_expr(e)?)?;
            path.push(ast::name_of(e)?);
            Some(path)
        }
        _ => None,
    }
}

/// Whether a parameter of the module `node` has no default.
fn needs_values(node: &SyntaxNode) -> bool {
    use SyntaxKind::*;
    let list = ast::child(node, ParamPortList);
    let mut assigns = list
        .iter()
        .flat_map(|l| l.descendants())
        .filter(|n| n.kind() == ParamAssign);
    assigns.any(|a| !ast::has_token(&a, Eq))
}

fn is_generate(k: SyntaxKind) -> bool {
    use SyntaxKind::*;
    matches!(k, LoopGenerate | IfGenerate | CaseGenerate | GenerateBlock)
}

/// LRM 6.6.3: `wor` and `trior` (true), `wand` and `triand` (false).
fn wired_of(node: &SyntaxNode) -> Option<bool> {
    use SyntaxKind::*;
    ast::token_kinds(node).find_map(|k| match k {
        KwWor | KwTrior => Some(true),
        KwWand | KwTriand => Some(false),
        _ => None,
    })
}

fn has_net_type(node: &SyntaxNode) -> bool {
    use SyntaxKind::*;
    ast::token_kinds(node).any(|k| {
        matches!(
            k,
            KwWire
                | KwTri
                | KwTri0
                | KwTri1
                | KwWand
                | KwWor
                | KwTriand
                | KwTrior
                | KwTrireg
                | KwSupply0
                | KwSupply1
                | KwUwire
                | KwInterconnect
        )
    })
}

/// Whether a data type names a type rather than only signing and ranges.
fn is_explicit_type(dt: &SyntaxNode) -> bool {
    use SyntaxKind::*;
    if ast::child(dt, TypeName).is_some()
        || ast::child(dt, StructType).is_some()
        || ast::child(dt, EnumType).is_some()
    {
        return true;
    }
    !matches!(
        ast::token_kinds(dt).next(),
        None | Some(LBracket | KwSigned | KwUnsigned)
    )
}

fn is_implicit_signing_only(dt: &SyntaxNode) -> bool {
    !is_explicit_type(dt) && ast::child(dt, SyntaxKind::PackedDim).is_none()
}

/// LRM 23.2.2.3: inputs and inouts are nets unless declared `var`; an
/// output is a variable when it has an explicit data type.
fn port_kind(dir: Direction, net: bool, var: bool, explicit: bool) -> SignalKind {
    if net {
        return SignalKind::Net;
    }
    if var {
        return SignalKind::Var;
    }
    match dir {
        Direction::In | Direction::InOut | Direction::Interface => SignalKind::Net,
        Direction::Ref => SignalKind::Var,
        Direction::Out => {
            if explicit {
                SignalKind::Var
            } else {
                SignalKind::Net
            }
        }
    }
}

pub(crate) fn truth(v: &Value) -> Option<bool> {
    match v {
        Value::Logic(l) => l.to_bool(),
        Value::Real(r) => Some(*r != 0.0),
        Value::Str(s) => Some(!s.is_empty()),
        Value::Array(_) => None,
    }
}

fn set_param(params: &mut Vec<Param>, name: String, value: ParamValue, span: Span) {
    params.retain(|p| p.name != name);
    params.push(Param {
        name,
        value,
        local: false,
        span,
    });
}

pub(crate) fn values_match(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Logic(x), Value::Logic(y)) => {
            let w = x.width().max(y.width());
            let signed = x.is_signed() && y.is_signed();
            let x = x.clone().resize(w).with_signed(signed);
            let y = y.clone().resize(w).with_signed(signed);
            x.case_eq(&y).to_bool() == Some(true)
        }
        (Value::Str(x), Value::Str(y)) => x == y,
        // LRM 5.9: next to a vector a string is one too.
        (Value::Str(s), v @ Value::Logic(_)) | (v @ Value::Logic(_), Value::Str(s)) => {
            values_match(&Value::Logic(string_bits(s)), v)
        }
        _ => match (real_of(a.clone()), real_of(b.clone())) {
            (Some(x), Some(y)) => x == y,
            _ => false,
        },
    }
}

/// Converts a value to type `t` as an assignment does (LRM 10.7): extended
/// by its own signedness, truncated, then given `t`'s signedness; 2-state
/// types turn x and z into 0.
pub(crate) fn convert(v: Value, t: &Ty) -> Value {
    if !t.unpacked.is_empty() {
        let elem = crate::eval::select_elem(t);
        return match v {
            Value::Array(items) => {
                Value::Array(items.into_iter().map(|x| convert(x, &elem)).collect())
            }
            Value::Logic(l) if l.width() == total_width(t) => convert(unflatten(&l, t), t),
            // LRM 5.9: a string literal fills an array of bytes from its left.
            Value::Str(s) if t.unpacked.len() == 1 && elem.width() == 8 => {
                let n = t.unpacked_sizes().first().copied().unwrap_or(0) as usize;
                let bytes = s.bytes().chain(std::iter::repeat(0)).take(n);
                let byte = |b: u8| Value::Logic(LogicVec::from_u64(8, b.into(), false));
                Value::Array(bytes.map(|b| convert(byte(b), &elem)).collect())
            }
            _ => {
                let n = t.unpacked_sizes().first().copied().unwrap_or(0) as usize;
                let x = convert(Value::Logic(LogicVec::xs(elem.width().max(1))), &elem);
                Value::Array(vec![x; if t.holds_constant() { n } else { 0 }])
            }
        };
    }
    if t.is_real() {
        return match (real_of(v.clone()), t.base) {
            (Some(r), Base::Shortreal) => Value::Real(f64::from(r as f32)),
            (Some(r), _) => Value::Real(r),
            (None, _) => v,
        };
    }
    if t.is_string() {
        return match v {
            Value::Logic(l) => Value::Str(bits_text(&l)),
            other => other,
        };
    }
    if !t.is_integral() {
        return v;
    }
    let l = match v {
        Value::Logic(l) => l,
        Value::Real(r) => real_bits(
            r,
            Shape {
                width: t.width(),
                signed: t.signed,
            },
        ),
        Value::Str(s) => crate::eval::string_bits(&s),
        v => flatten(&v)
            .filter(|l| l.width() == t.width())
            .unwrap_or_else(|| LogicVec::xs(t.width().max(1))),
    };
    Value::Logic(fit(&l, t))
}

pub(crate) fn fit(l: &LogicVec, t: &Ty) -> LogicVec {
    let v = l.resize(t.width().max(1)).with_signed(t.signed);
    if t.four_state {
        v
    } else {
        two_state(v)
    }
}

pub(crate) fn two_state(mut v: LogicVec) -> LogicVec {
    if v.is_known() {
        return v;
    }
    for i in 0..v.width() {
        if !v.get(i).is_known() {
            v.set(i, verilox_const::Bit::Zero);
        }
    }
    v
}

/// LRM 6.12.1: x and z bits count as 0.
pub(crate) fn to_f64(l: LogicVec) -> f64 {
    match two_state(l).to_bigint() {
        Some(b) => b.to_string().parse().unwrap_or(f64::NAN),
        None => f64::NAN,
    }
}

/// `'0`, `'1`, `'x` or `'z`.
fn is_fill(e: &SyntaxNode) -> bool {
    match e.kind() {
        SyntaxKind::ParenExpr => ast::first_expr(e).as_ref().is_some_and(is_fill),
        SyntaxKind::LiteralExpr => {
            ast::first_token(e).is_some_and(|t| t.kind() == SyntaxKind::UnbasedUnsized)
        }
        _ => false,
    }
}

/// Whether the value of `e` depends on the type it is assigned to
/// (LRM 10.8, 11.6.1).
fn needs_type(e: &SyntaxNode) -> bool {
    use SyntaxKind::*;
    match e.kind() {
        AssignPatternExpr | TaggedExpr | ConcatExpr => true,
        ParenExpr => ast::first_expr(e).as_ref().is_some_and(needs_type),
        ConditionalExpr => ast::exprs(e)
            .collect::<Vec<_>>()
            .iter()
            .skip(1)
            .any(needs_type),
        UnaryExpr => matches!(ast::operator(e), Some(Plus | Minus | Tilde)),
        BinaryExpr => ast::operator(e).is_some_and(|op| !is_relation(op)),
        _ => is_fill(e),
    }
}

fn is_string_literal(e: &SyntaxNode) -> bool {
    match e.kind() {
        SyntaxKind::ParenExpr => ast::first_expr(e).as_ref().is_some_and(is_string_literal),
        SyntaxKind::LiteralExpr => ast::token_kinds(e).next() == Some(SyntaxKind::StringLiteral),
        _ => false,
    }
}

/// LRM 6.20.2: a parameter without a type takes the type of its value, so a
/// string literal makes it a packed value.
fn packed_string(v: Value, t: Ty) -> (Value, Ty) {
    match v {
        Value::Str(s) if t.is_integral() => (Value::Logic(crate::eval::string_bits(&s)), t),
        v => (v, t),
    }
}

fn signed_as(v: Value, t: Ty, signed: Option<bool>) -> (Value, Ty) {
    let (v, mut t) = packed_string(v, t);
    match (v, signed) {
        (Value::Logic(l), Some(s)) => {
            t.signed = s;
            (Value::Logic(l.with_signed(s)), t)
        }
        (v, _) => (v, t),
    }
}

/// Names of the instances an instantiation creates, with their index
/// tuples: `u[1][0]` for arrays, the bare name otherwise.
pub(crate) fn element_name(name: &str, index: &[i64]) -> String {
    let index: String = index.iter().map(|i| format!("[{i}]")).collect();
    format!("{name}{index}")
}

fn element_names(name: &str, indices: Option<Vec<Vec<i64>>>) -> Vec<(Option<Vec<i64>>, String)> {
    match indices {
        Some(v) => v
            .into_iter()
            .map(|ix| {
                let n = element_name(name, &ix);
                (Some(ix), n)
            })
            .collect(),
        None => vec![(None, name.to_string())],
    }
}
