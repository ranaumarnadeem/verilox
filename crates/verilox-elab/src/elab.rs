// SPDX-License-Identifier: Apache-2.0
mod modules;
mod share;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use verilox_const::LogicVec;
use verilox_diag::{Code, Diagnostic};
use verilox_hir::internal as ast;
use verilox_hir::{DefKind, Definition, Library};
use verilox_span::Span;
use verilox_syntax::internal::SyntaxNodePtr;
use verilox_syntax::{SyntaxKind, SyntaxNode};

use crate::eval::{literal_too_wide, literal_value, ConstCall, Reads};
use crate::ir::SignalId;
use crate::lower::{flatten, pull, supply};
use crate::scope::{Env, Frame, FrameId, Modport, Sym};
use crate::ty::{Base, Ty, Value};
use crate::unroll::UNROLL_NODES;
use crate::{
    Design, Direction, Instance, InstanceId, InstanceKind, Instances, Item, Options, Param,
    ParamValue, Port, Scope, Signal, SignalKind,
};
use modules::{Interface, Module, Open};
use share::{Context, Copied, Finished};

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
const MAX_INSTANCES: usize = 1 << 20;

/// A parameter override value, evaluated where the override is written.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum OvrVal {
    Value(Value, Ty),
    Type(Ty),
    Empty,
}

#[derive(Clone, Debug)]
pub(crate) struct Override {
    name: Option<String>,
    pos: Option<usize>,
    val: OvrVal,
    span: Option<Span>,
}

type Inherited = Vec<(Vec<String>, OvrVal, Option<Span>)>;
type IfaceBindings = HashMap<String, (Option<InstanceId>, Option<String>)>;

struct Defparam {
    path: Vec<String>,
    value: SyntaxNode,
    env: Env,
    span: Option<Span>,
}

struct Pending {
    env: Env,
    inst: SyntaxNode,
    hier: SyntaxNode,
    def: Definition,
}

pub(crate) struct InstState {
    pub id: InstanceId,
    pub nettype_none: bool,
    key: String,
    context: Context,
    overrides: Vec<Override>,
    used: Vec<bool>,
    positional: usize,
    has_port_list: bool,
    pending: Vec<Pending>,
    pub checks: Vec<(Env, SyntaxNode)>,
    defparams: Vec<Defparam>,
    inherited: Inherited,
    port_order: Vec<(String, Option<Span>)>,
    port_dirs: HashMap<String, Direction>,
    blackboxes: Vec<(Env, SyntaxNode, Vec<InstanceId>)>,
    signal_index: HashMap<String, usize>,
    /// Declarations seen of each signal, as `DECL_*` bits.
    decls: HashMap<String, u8>,
}

impl InstState {
    /// The state of an instance whose elaboration is done, for lowering an
    /// item of it again.
    fn bare(id: InstanceId, nettype_none: bool) -> InstState {
        InstState {
            id,
            nettype_none,
            key: String::new(),
            context: Context::default(),
            overrides: Vec::new(),
            used: Vec::new(),
            positional: 0,
            has_port_list: false,
            pending: Vec::new(),
            checks: Vec::new(),
            defparams: Vec::new(),
            inherited: Vec::new(),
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
    ifaces: IfaceBindings,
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
    Port,
    AnsiPort,
    Data,
    Net,
    Implicit,
}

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
    inst_frames: HashMap<InstanceId, FrameId>,
    /// Copy equal instances instead of elaborating each.
    share: bool,
    finished: HashMap<String, Vec<Finished>>,
    /// In order of where the copies start.
    copies: Vec<Copied>,
    /// Modules elaborated on their own, by specialization.
    modules: HashMap<String, Vec<Module>>,
    module_names: HashMap<String, ModuleNames>,
    /// Modules being elaborated on their own, outermost first.
    open: Vec<Open>,
    interfaces: HashMap<InstanceId, Rc<Interface>>,
    /// Instances that references through other instances name.
    parts: HashMap<(InstanceId, InstanceId), InstanceId>,
    pub stack: Vec<InstState>,
    blackboxed: HashSet<String>,
    /// Whether any `let` is declared, so expressions may stand for one.
    pub(crate) has_lets: bool,
    /// Items that name a member of an instance still being elaborated, such
    /// as a sibling declared later, lowered again once the design is done.
    deferred: Vec<(Vec<InstanceId>, bool, Env, SyntaxNode)>,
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
    pub jumps: crate::unroll::Jumps,
    /// Spans already reported by the checks of constant expressions and
    /// type names, which see one node several times.
    pub(crate) const_seen: HashSet<Span>,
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
    /// Whether the evaluation in progress stopped at its depth, which is
    /// reported already.
    pub too_deep: bool,
    /// Names of lowered functions by instance, declaration and the values of
    /// the arguments they are lowered for.
    pub lowered_fns: HashMap<(InstanceId, SyntaxNode, String), String>,
    /// Result type of the function body being lowered.
    pub fn_result: Option<Ty>,
    /// Index of each file's tree root in the library.
    roots: HashMap<SyntaxNode, usize>,
    /// The constants a loop that last unrolled to its end left behind.
    pub loop_exits: HashMap<SyntaxNode, Vec<(String, Value)>>,
    /// Set by the loop that just ended because its condition became false.
    pub loop_exit: Option<Vec<(String, Value)>>,
    /// Qualified names of nettypes, whose declarations declare nets.
    nettypes: HashSet<String>,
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
            inst_frames: HashMap::new(),
            share: share && opts.expand,
            finished: HashMap::new(),
            copies: Vec::new(),
            modules: HashMap::new(),
            module_names: HashMap::new(),
            open: Vec::new(),
            interfaces: HashMap::new(),
            parts: HashMap::new(),
            stack: Vec::new(),
            blackboxed: HashSet::new(),
            has_lets: false,
            deferred: Vec::new(),
            later: false,
            finalizing: false,
            loop_blocks: 0,
            runaway_loops: HashSet::new(),
            timing: None,
            pulls: Vec::new(),
            primitives: HashMap::new(),
            instance_limit_reported: false,
            fallback: lib.units.first().map(|u| Span::new(u.file, 0, 0)),
            cur_unit: None,
            unroll_left: None,
            jumps: crate::unroll::Jumps::default(),
            const_seen: HashSet::new(),
            opaque: None,
            specparams: HashSet::new(),
            inlining: crate::inline::Inlining::default(),
            call_effects: HashMap::new(),
            calls: HashMap::new(),
            reads: Vec::new(),
            steps_left: None,
            too_deep: false,
            lowered_fns: HashMap::new(),
            fn_result: None,
            loop_exits: HashMap::new(),
            loop_exit: None,
            names: HashSet::new(),
            nettypes: HashSet::new(),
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
        let unit_env = Env {
            frames: vec![self.unit],
            ..Env::default()
        };
        let unit_items: Vec<SyntaxNode> = self.lib.unit_items().collect();
        self.items(&unit_env, unit_items, false);
        let mut tops = Vec::new();
        for def in self.pick_tops() {
            if !self.opts.expand {
                tops.push(self.top_module(&def));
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
                inherited: Vec::new(),
            });
            tops.push(id);
        }
        self.finalizing = true;
        for (chain, nettype_none, env, node) in std::mem::take(&mut self.deferred) {
            let last = chain.len() - 1;
            for (k, &i) in chain.iter().enumerate() {
                self.stack
                    .push(InstState::bare(i, k == last && nettype_none));
            }
            self.check_item(&env, &node);
            self.stack.truncate(self.stack.len() - chain.len());
        }
        let mut seen = HashSet::new();
        let diagnostics = self
            .diags
            .into_iter()
            .filter(|d| seen.insert((d.code, d.span, d.message.clone())))
            .collect();
        Design {
            instances: self.instances,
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

    pub fn new_frame(&mut self) -> FrameId {
        self.frames.push(Frame::default());
        self.frames.len() - 1
    }

    pub fn current(&self) -> Option<InstanceId> {
        self.stack.last().map(|s| s.id)
    }

    fn check_literals(&mut self) {
        let mut found = Vec::new();
        let mut sizes = Vec::new();
        for unit in &self.lib.units {
            for lit in unit
                .root
                .descendants()
                .filter(|n| n.kind() == SyntaxKind::LiteralExpr)
            {
                let text = ast::text(&lit);
                let shown = match text.char_indices().nth(40) {
                    Some((i, _)) => format!("{}...", &text[..i]),
                    None => text.clone(),
                };
                if literal_too_wide(&text) {
                    sizes.push((
                        self.lib.span(&lit),
                        format!(
                            "literal {shown} is wider than {} bits",
                            verilox_const::MAX_WIDTH
                        ),
                    ));
                    continue;
                }
                if let Some((v, true)) = literal_value(&text) {
                    found.push((
                        self.lib.span(&lit),
                        format!("literal {shown} does not fit in {} bits", v.width()),
                    ));
                }
            }
        }
        for (span, msg) in found {
            self.diag(Code::LiteralTrunc, span, msg);
        }
        for (span, msg) in sizes {
            self.diag(Code::BadLiteralSize, span, msg);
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
            for n in d
                .node
                .descendants()
                .filter(|n| n.kind() == SyntaxKind::Instantiation)
            {
                if let Some(name) =
                    ast::child(&n, SyntaxKind::TypeName).and_then(|t| ast::path_segments(&t).pop())
                {
                    used.insert(name);
                }
            }
        }
        let mut tops: Vec<Definition> = self
            .lib
            .definitions
            .iter()
            .filter(|d| d.kind == DefKind::Module && !d.library && !used.contains(&d.name))
            .cloned()
            .collect();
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
            for i in 0..self.frames[fid].wildcard.len() {
                let pkg = &self.frames[fid].wildcard[i];
                let frame = match self.packages.get(pkg) {
                    Some(f) => *f,
                    None => {
                        let pkg = pkg.clone();
                        self.package_frame(&pkg)
                    }
                };
                if let Some(s) = frame.and_then(|f| self.frames[f].names.get(name)) {
                    return Some(s.clone());
                }
            }
        }
        None
    }

    pub fn package_sym(&mut self, pkg: &str, name: &str) -> Option<Sym> {
        let f = self.package_frame(pkg)?;
        self.frames[f].names.get(name).cloned()
    }

    pub fn package_frame(&mut self, name: &str) -> Option<FrameId> {
        if let Some(f) = self.packages.get(name) {
            return *f;
        }
        let def = self
            .lib
            .find(name)
            .filter(|d| d.kind == DefKind::Package)?
            .clone();
        // Inserted first, so that the package can name its own items.
        let frame = self.new_frame();
        self.packages.insert(name.to_string(), Some(frame));
        let env = Env {
            frames: vec![self.unit, frame],
            type_prefix: format!("{name}::"),
            ..Env::default()
        };
        let saved = std::mem::take(&mut self.stack);
        let items: Vec<SyntaxNode> = def.node.children().collect();
        self.items(&env, items, false);
        self.stack = saved;
        Some(frame)
    }

    pub fn define(&mut self, env: &Env, name: String, sym: Sym) {
        if let Some(&f) = env.frames.last() {
            self.frames[f].names.insert(name, sym);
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
            overrides: std::mem::take(&mut s.overrides),
            positional: 0,
            has_port_list: ast::child(&def.node, SyntaxKind::ParamPortList).is_some(),
            pending: Vec::new(),
            checks: Vec::new(),
            blackboxes: Vec::new(),
            defparams: Vec::new(),
            inherited: std::mem::take(&mut s.inherited),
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
        let env = self.enter(id, &mut s);

        let mut body = Vec::new();
        let mut in_header = true;
        for c in node.children() {
            match c.kind() {
                SyntaxKind::Name | SyntaxKind::EndLabel | SyntaxKind::Attribute => {}
                SyntaxKind::ImportDecl if in_header => self.import(&env, &c),
                SyntaxKind::ParamPortList => {
                    self.param_ports(&env, &c);
                }
                SyntaxKind::PortList => {
                    in_header = false;
                    self.ansi_ports(&env, &c, &s.ifaces);
                }
                SyntaxKind::NonAnsiPortList => {
                    in_header = false;
                    self.non_ansi_list(&c);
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
            return id;
        }

        self.items(&env, body, true);
        self.unused_overrides(&def.name);
        self.finish_ports(&env);
        if body_params && self.recurses(&s, id, plain, span) {
            self.stack.pop();
            self.unroll_left = parent_unroll;
            return id;
        }
        let pending = self
            .stack
            .last_mut()
            .map(|st| std::mem::take(&mut st.pending))
            .unwrap_or_default();
        for p in pending {
            self.spawn(&p.env, &p.inst, &p.hier, &p.def);
        }
        let checks = self
            .stack
            .last_mut()
            .map(|st| std::mem::take(&mut st.checks))
            .unwrap_or_default();
        for (env, node) in checks {
            let diags = self.diags.len();
            let procs = self.instances[id].processes.len();
            self.later = false;
            self.check_item(&env, &node);
            if self.later && !self.finalizing {
                self.diags.truncate(diags);
                self.instances[id].processes.truncate(procs);
                let none = self.stack.last().is_some_and(|st| st.nettype_none);
                // Upward names resolve through the same scopes later.
                let chain = self.scope_chain();
                self.deferred.push((chain, none, env, node));
                self.this_unique();
            }
        }
        let blackboxes = self
            .stack
            .last_mut()
            .map(|st| std::mem::take(&mut st.blackboxes))
            .unwrap_or_default();
        for (env, hier, ids) in blackboxes {
            self.lower_blackbox_connections(&env, &hier, &ids);
        }
        if let Some(st) = self.stack.pop() {
            self.finish(st, s, loop_blocks);
        }
        self.unroll_left = parent_unroll;
        id
    }

    /// Whether an instance above is of the same definition with the same
    /// parameter values, or too many are above; reports it.
    fn recurses(&mut self, s: &Spawn, id: InstanceId, plain: bool, span: Span) -> bool {
        if !self.opts.expand && s.def.kind == DefKind::Module {
            self.add_module(s, id, plain);
            return false;
        }
        let key = self.instances[id].specialization();
        let n = self.stack.len();
        let recursive = n > MAX_DEPTH || self.stack[..n - 1].iter().any(|st| st.key == key);
        if let Some(st) = self.stack.last_mut() {
            st.key = key;
        }
        if recursive {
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
        if !unused.is_empty() {
            self.this_unique();
        }
        for o in unused {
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

    /// Walks the items of one scope in order.
    pub fn items(&mut self, env: &Env, nodes: Vec<SyntaxNode>, top: bool) {
        let nodes = flatten_regions(nodes);
        self.prescan_defparams(env, &nodes);
        let mut construct = 0;
        for item in &nodes {
            match item.kind() {
                SyntaxKind::ParamDecl => self.param_decl(env, item, top, false),
                SyntaxKind::TypedefDecl => self.typedef(env, item),
                SyntaxKind::NettypeDecl => self.nettype(env, item),
                SyntaxKind::FunctionDecl => {
                    self.void_return(item);
                    if let Some(n) = ast::name_of(item) {
                        let sym = Sym::Func {
                            node: item.clone(),
                            frames: env.frames.clone(),
                        };
                        self.define(env, n, sym);
                    }
                }
                SyntaxKind::LetDecl => {
                    if let Some(n) = ast::name_of(item) {
                        self.has_lets = true;
                        let sym = Sym::Func {
                            node: item.clone(),
                            frames: env.frames.clone(),
                        };
                        self.define(env, n, sym);
                    }
                }
                SyntaxKind::TaskDecl => {
                    if let Some(n) = ast::name_of(item) {
                        let sym = Sym::Task {
                            node: item.clone(),
                            frames: env.frames.clone(),
                        };
                        self.define(env, n, sym);
                    }
                }
                SyntaxKind::ImportDecl => self.import(env, item),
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
                SyntaxKind::ModportDecl => self.modport(env, item),
                SyntaxKind::LoopGenerate => {
                    construct += 1;
                    self.loop_generate(env, item, construct, &nodes);
                }
                SyntaxKind::IfGenerate | SyntaxKind::CaseGenerate => {
                    construct += 1;
                    self.cond_generate(env, item, construct, &nodes);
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
            st.checks.push((env.clone(), node.clone()));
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
                    consts.insert(name.clone(), (value.clone(), ty));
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
        let mut found = Vec::new();
        for d in nodes
            .iter()
            .filter(|n| n.kind() == SyntaxKind::DefparamDecl)
        {
            for a in ast::children(d, SyntaxKind::DefparamAssign) {
                let ex = ast::exprs(&a);
                let (Some(target), Some(value)) = (ex.first(), ex.get(1)) else {
                    continue;
                };
                let Some(mut path) = member_path(target) else {
                    continue;
                };
                if path.len() > 2 {
                    self.this_unique();
                }
                let span = self.lib.span(&a);
                let inst_name = self.current().map(|id| self.instances[id].name.clone());
                if path.len() > 2 && inst_name.as_deref() == path.first().map(String::as_str) {
                    path.remove(0);
                }
                found.push((path, value.clone(), span));
            }
        }
        for (path, value, span) in found {
            self.diag(
                Code::Defparam,
                span,
                format!(
                    "defparam of '{}' is deprecated; override the parameter in the instantiation",
                    path.join(".")
                ),
            );
            if let Some(st) = self.stack.last_mut() {
                st.defparams.push(Defparam {
                    path,
                    value,
                    env: env.clone(),
                    span,
                });
            }
        }
    }

    fn import(&mut self, env: &Env, node: &SyntaxNode) {
        for item in ast::children(node, SyntaxKind::ImportItem) {
            let mut names: Vec<String> = ast::children(&item, SyntaxKind::Name)
                .filter_map(|n| ast::name_text(&n))
                .collect();
            names.extend(
                ast::tokens(&item)
                    .filter(|t| matches!(t.kind(), SyntaxKind::Ident | SyntaxKind::EscapedIdent))
                    .map(|t| ast::ident_text(&t)),
            );
            let Some(pkg) = names.first().cloned() else {
                continue;
            };
            if self.package_frame(&pkg).is_none() {
                let span = self.lib.span(&item);
                self.diag(
                    Code::Undeclared,
                    span,
                    format!("undeclared package '{pkg}'"),
                );
                continue;
            }
            if ast::has_token(&item, SyntaxKind::Star) {
                if let Some(f) = env.frames.last() {
                    if !self.frames[*f].wildcard.contains(&pkg) {
                        self.frames[*f].wildcard.push(pkg);
                    }
                }
            } else if let Some(name) = names.get(1).cloned() {
                match self.package_sym(&pkg, &name) {
                    Some(sym) => self.define(env, name, sym),
                    None => {
                        let span = self.lib.span(&item);
                        self.diag(
                            Code::Undeclared,
                            span,
                            format!("undeclared identifier '{pkg}::{name}'"),
                        );
                    }
                }
            }
        }
    }

    fn take_override(&mut self, name: &str, local: bool) -> Option<OvrVal> {
        let def = self
            .current()
            .map(|id| self.instances[id].definition.clone())?;
        let st = self.stack.last_mut()?;
        let mut found = None;
        if let Some(i) = st
            .inherited
            .iter()
            .position(|(p, _, _)| p.len() == 1 && p[0] == name)
        {
            found = Some(st.inherited.remove(i).1);
        }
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
        let mut err = None;
        if let Some(i) = hit {
            st.used[i] = true;
            if local {
                err = Some(st.overrides[i].span);
            } else if found.is_none() {
                found = Some(st.overrides[i].val.clone());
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
        let declared = match &dt {
            Some(d) if is_implicit_signing_only(d) => None,
            Some(d) => Some(self.resolve_type(env, d)),
            None => None,
        };
        let force_signed = dt.as_ref().and_then(|d| {
            if ast::has_token(d, SyntaxKind::KwSigned) {
                Some(true)
            } else if ast::has_token(d, SyntaxKind::KwUnsigned) {
                Some(false)
            } else {
                None
            }
        });
        if let (Some(d), Some(t)) = (&dt, &declared) {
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
            if is_type {
                let ty = match ovr {
                    Some(OvrVal::Type(t)) => t,
                    _ => self
                        .type_operand(env, &pa)
                        .unwrap_or_else(|| Ty::logic(1, false)),
                };
                self.define(env, name.clone(), Sym::Type(ty.clone()));
                if record {
                    self.push_param(name, ParamValue::Type(ty), local, span);
                }
                continue;
            }
            let dims: Vec<(i64, i64)> = ast::children(&pa, SyntaxKind::UnpackedDim)
                .filter_map(|d| self.dim_range(env, &d))
                .collect();
            let declared = if dims.is_empty() {
                declared.clone()
            } else {
                let mut t = declared.clone().unwrap_or_else(|| Ty::logic(1, false));
                t.unpacked.splice(0..0, dims);
                Some(t)
            };
            let (value, ty) = match ovr {
                Some(OvrVal::Value(v, vty)) => match &declared {
                    Some(t) => (convert(v, t), t.clone()),
                    None => signed_as(v, vty, force_signed),
                },
                _ => match ast::exprs(&pa).last() {
                    Some(e) => {
                        self.const_names(env, e, !specparam);
                        match &declared {
                            Some(t) => (self.eval_to(env, e, t), t.clone()),
                            None => {
                                let (v, t) = self.eval_typed(env, e);
                                signed_as(v, t, force_signed)
                            }
                        }
                    }
                    None => (Value::Logic(LogicVec::xs(32)), Ty::integer()),
                },
            };
            if let Some(&f) = env.frames.last().filter(|_| specparam) {
                self.specparams.insert((f, name.clone()));
            }
            self.define(
                env,
                name.clone(),
                Sym::Const {
                    value: value.clone(),
                    ty: Rc::new(ty.clone()),
                },
            );
            if record {
                self.push_param(name, ParamValue::Value(value, ty), local, span);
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
        let e = ast::exprs(node).into_iter().last()?;
        match self.lookup_expr(env, &e) {
            Some(Sym::Type(t)) => Some(t),
            _ => None,
        }
    }

    /// Value and type of an expression whose type comes from the value.
    pub fn eval_typed(&mut self, env: &Env, e: &SyntaxNode) -> (Value, Ty) {
        let v = self.eval_self(env, e);
        match v {
            Value::Real(_) => (v, Ty::simple(Base::Real, 64, true)),
            // LRM 5.9: a string literal is an unsigned packed value of 8 bits
            // a character. The value stays text for cells that take strings.
            Value::Str(ref s) if is_string_literal(e) => {
                let width = crate::eval::string_bits(s).width();
                (v, Ty::logic(width, false))
            }
            Value::Str(_) => (v, Ty::simple(Base::String, 0, false)),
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
        self.define(env, name, Sym::Type(ty));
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
        self.define(env, name, Sym::Type(ty));
    }

    pub fn enum_consts(&mut self, env: &Env, dt: &SyntaxNode, ty: &Ty) {
        if ast::child(dt, SyntaxKind::EnumType).is_none() {
            return;
        }
        let mut elem = ty.clone();
        elem.unpacked.clear();
        let elem = Rc::new(elem);
        for (n, v) in ty.enum_values.iter() {
            self.define(
                env,
                n.clone(),
                Sym::Const {
                    value: Value::Logic(v.clone()),
                    ty: elem.clone(),
                },
            );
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
        for d in ast::children(node, SyntaxKind::Declarator) {
            let Some(name) = ast::name_of(&d) else {
                continue;
            };
            let t = self.with_unpacked(env, &d, ty.clone());
            let span = self.lib.span(&d);
            let (kind, from) = match &ty.name {
                Some(n) if self.nettypes.contains(n) => (SignalKind::Net, DeclFrom::Net),
                _ => (SignalKind::Var, DeclFrom::Data),
            };
            self.declare_signal(env, &name, kind, t, span, from);
            if !ast::exprs(&d).is_empty() {
                self.record(env, &d, true);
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
        for d in ast::children(node, SyntaxKind::Declarator) {
            let Some(name) = ast::name_of(&d) else {
                continue;
            };
            let t = self.with_unpacked(env, &d, ty.clone());
            let span = self.lib.span(&d);
            self.declare_signal(env, &name, SignalKind::Net, t, span, DeclFrom::Net);
            self.note_wired(env, &name, wired_of(node));
            if !ast::exprs(&d).is_empty() || supply(&d).or_else(|| pull(&d)).is_some() {
                self.record(env, &d, true);
            }
        }
    }

    /// Reports a declaration whose net type, one of `kinds`, gives the net a
    /// value while nothing drives it.
    fn net_strength(&mut self, node: &SyntaxNode, kinds: &[SyntaxKind]) {
        let Some(t) = kinds.iter().find_map(|k| ast::token(node, *k)) else {
            return;
        };
        let message = format!(
            "'{}' is not followed, the value while nothing drives it is unknown",
            t.text()
        );
        self.diag(Code::Unfollowed, self.lib.span(node), message);
    }

    fn port_decl(&mut self, env: &Env, node: &SyntaxNode) {
        self.net_strength(node, PULLED_PORT);
        let dir = direction_of(node).unwrap_or(Direction::InOut);
        let net = has_net_type(node);
        let var = ast::has_token(node, SyntaxKind::KwVar);
        let dt = ast::child(node, SyntaxKind::DataType);
        let explicit = dt.as_ref().is_some_and(is_explicit_type);
        let ty = match &dt {
            Some(d) => self.resolve_type(env, d),
            None => Ty::logic(1, false),
        };
        let kind = port_kind(dir, net, var, explicit);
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
            self.note_wired(env, &name, wired_of(node));
            if !ast::exprs(&d).is_empty() {
                self.record(env, &d, true);
            }
        }
    }

    fn note_wired(&mut self, env: &Env, name: &str, wired: Option<bool>) {
        let (Some(or), Some(id)) = (wired, self.current()) else {
            return;
        };
        let rel = env.qualify(name);
        let inst = &mut self.instances[id];
        if !inst.wired.iter().any(|(n, _)| *n == rel) {
            inst.wired.push((rel, or));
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
        let rel = env.qualify(name);
        let Some(id) = self.current() else {
            self.define(env, name.to_string(), Sym::Signal { ty, id: None });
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
                    DeclFrom::Port | DeclFrom::AnsiPort | DeclFrom::Implicit => {}
                }
                if ty.width() > s.ty.width()
                    || (!matches!(from, DeclFrom::Port | DeclFrom::AnsiPort)
                        && ty.width() == s.ty.width())
                {
                    s.ty = ty;
                }
                s.ty.clone()
            }
            None => {
                inst.signals.push(Signal {
                    name: rel.clone(),
                    kind,
                    ty: ty.clone(),
                    implicit: from == DeclFrom::Implicit,
                    span,
                });
                ty
            }
        };
        let sig = SignalId::new(id, index);
        self.define(
            env,
            name.to_string(),
            Sym::Signal {
                ty: final_ty,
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
            DeclFrom::Port => (*seen & (PORT | ANSI) != 0, PORT),
            DeclFrom::AnsiPort => (*seen != 0, ANSI),
            DeclFrom::Data | DeclFrom::Net => (*seen & (BODY | ANSI) != 0, BODY),
            DeclFrom::Implicit => (false, 0),
        };
        *seen |= bit;
        clash
    }

    fn add_port(&mut self, name: String, direction: Direction, ty: Option<Ty>, span: Option<Span>) {
        let Some(id) = self.current() else { return };
        let span = span.unwrap_or_else(|| self.own_span(id));
        self.instances[id].ports.push(Port {
            name,
            direction,
            ty,
            span,
        });
    }

    fn ansi_ports(&mut self, env: &Env, list: &SyntaxNode, ifaces: &IfaceBindings) {
        let mut prev: Option<(Direction, SignalKind, Ty)> = None;
        let mut last_wired = None;
        for p in ast::children(list, SyntaxKind::AnsiPort) {
            self.net_strength(&p, PULLED_PORT);
            let Some(name) = ast::name_of(&p) else {
                continue;
            };
            let span = self.lib.span(&p);
            if let Some((_, modport)) = self.iface_port_type(&p) {
                let (mut inst, conn_mp) = ifaces.get(&name).cloned().unwrap_or((None, None));
                if let (Some(bound), Some(module)) = (inst, self.open_module()) {
                    inst = self.port_interface(module, &name, bound);
                }
                let modport = modport.or(conn_mp);
                if let (Some(bound), Some(id)) = (inst, self.current()) {
                    let entry = (name.clone(), bound, modport.clone());
                    self.instances[id].interface_ports.push(entry);
                }
                self.define(
                    env,
                    name.clone(),
                    Sym::IfacePort {
                        iface: inst,
                        modport,
                    },
                );
                self.add_port(name, Direction::Interface, None, span);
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
            self.note_wired(env, &name, last_wired);
            let default = ast::exprs(&p).into_iter().last();
            if default.is_some() && dir != Direction::In {
                self.record(env, &p, true);
            }
            if let (Some(x), Direction::In, Some(id)) = (default, dir, self.current()) {
                if let Some(value) = flatten(&self.eval_to(env, &x, &ty)) {
                    let defaults = &mut self.instances[id].port_defaults;
                    defaults.push((name.clone(), value));
                }
            }
            self.add_port(name, dir, Some(ty), span);
        }
    }

    /// Interface name and modport of an interface port declaration.
    fn iface_port_type(&self, p: &SyntaxNode) -> Option<(String, Option<String>)> {
        if let Some(ipt) = ast::child(p, SyntaxKind::InterfacePortType) {
            let names: Vec<String> = ast::children(&ipt, SyntaxKind::Name)
                .filter_map(|n| ast::name_text(&n))
                .collect();
            if ast::has_token(&ipt, SyntaxKind::KwInterface) {
                return Some((String::new(), names.first().cloned()));
            }
            return Some((names.first().cloned()?, names.get(1).cloned()));
        }
        if direction_of(p).is_some() || has_net_type(p) {
            return None;
        }
        let dt = ast::child(p, SyntaxKind::DataType)?;
        if dt.children().count() != 1 {
            return None;
        }
        let tn = ast::child(&dt, SyntaxKind::TypeName)?;
        let segs = ast::path_segments(&tn);
        let [n] = segs.as_slice() else { return None };
        self.lib
            .find(n)
            .filter(|d| d.kind == DefKind::Interface)
            .map(|d| (d.name.clone(), None))
    }

    fn non_ansi_list(&mut self, list: &SyntaxNode) {
        let mut order = Vec::new();
        for p in ast::children(list, SyntaxKind::NonAnsiPort) {
            let name = ast::name_of(&p).or_else(|| {
                ast::exprs(&p)
                    .first()
                    .and_then(|e| ast::path_segments(e).pop())
            });
            if let Some(name) = name {
                order.push((name, self.lib.span(&p)));
            }
        }
        if let Some(st) = self.stack.last_mut() {
            st.port_order = order;
        }
    }

    fn finish_ports(&mut self, env: &Env) {
        let Some(st) = self.stack.last() else { return };
        let order = st.port_order.clone();
        let dirs = st.port_dirs.clone();
        let id = st.id;
        for (name, span) in order {
            let dir = dirs.get(&name).copied().unwrap_or(Direction::InOut);
            let ty = match self.instances[id].signal(&name) {
                Some(s) => s.ty.clone(),
                None => {
                    let ty = Ty::logic(1, false);
                    self.declare_signal(
                        env,
                        &name,
                        SignalKind::Net,
                        ty.clone(),
                        span,
                        DeclFrom::Port,
                    );
                    ty
                }
            };
            self.add_port(name, dir, Some(ty), span);
        }
    }

    fn modport(&mut self, env: &Env, node: &SyntaxNode) {
        let Some(id) = self.current() else { return };
        for item in ast::children(node, SyntaxKind::ModportItem) {
            let Some(name) = ast::name_of(&item) else {
                continue;
            };
            let mut dir = Direction::InOut;
            let mut members = Vec::new();
            for p in ast::children(&item, SyntaxKind::ModportPort) {
                if let Some(d) = direction_of(&p) {
                    dir = d;
                }
                if ast::has_token(&p, SyntaxKind::KwImport)
                    || ast::has_token(&p, SyntaxKind::KwExport)
                {
                    continue;
                }
                if let Some(m) = ast::name_of(&p) {
                    members.push((m, dir));
                }
            }
            self.instances[id].modports.push(Modport {
                name: name.clone(),
                members,
            });
            self.define(env, name, Sym::Modport);
        }
    }

    fn add_scope(&mut self, env: &Env, node: &SyntaxNode) {
        let Some(id) = self.current() else { return };
        let span = self.lib.span(node);
        let span = span.unwrap_or_else(|| self.own_span(id));
        self.instances[id].scopes.push(Scope {
            name: env.scope_name(),
            span,
        });
    }

    /// `genblk<n>`, with zeros inserted until it clashes with no name
    /// declared in the scope (LRM 27.6).
    fn genblk(&self, n: usize, nodes: &[SyntaxNode]) -> String {
        let declared = declared_names(nodes);
        let taken = |name: &String| {
            declared.contains(name)
                || self
                    .stack
                    .last()
                    .is_some_and(|st| st.signal_index.contains_key(name))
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

    fn loop_generate(&mut self, env: &Env, node: &SyntaxNode, n: usize, nodes: &[SyntaxNode]) {
        let Some(init) = ast::child(node, SyntaxKind::GenvarInit) else {
            return;
        };
        let Some(gv) = ast::name_of(&init) else {
            return;
        };
        let Some(first) = ast::exprs(&init)
            .first()
            .and_then(|e| self.eval_self(env, e).as_i64())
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
        let base = label.unwrap_or_else(|| self.genblk(n, nodes));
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
        self.define(env, base, Sym::GenArray(blocks));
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
            if truth(&self.eval_self(&iter_env, cond)) != Some(true) {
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
            self.step(&mut step_env, step);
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
                let operands: Vec<SyntaxNode> = [sel.clone()].into_iter().chain(labels).collect();
                let common = self.common_shape(env, &operands);
                let mut at_common = |x: &SyntaxNode| match self.eval_self(env, x) {
                    Value::Logic(_) => Value::Logic(self.eval_at(env, x, common)),
                    other => other,
                };
                let sv = at_common(&sel);
                let mut default = None;
                for item in ast::children(node, SyntaxKind::CaseGenerateItem) {
                    let body = item.children().find(|c| !ast::is_expr(c.kind()));
                    if ast::has_token(&item, SyntaxKind::KwDefault) {
                        default = body;
                        continue;
                    }
                    for e in ast::exprs(&item) {
                        if values_match(&sv, &at_common(&e)) {
                            return body;
                        }
                    }
                }
                default
            }
            _ => None,
        }
    }

    fn cond_generate(&mut self, env: &Env, node: &SyntaxNode, n: usize, nodes: &[SyntaxNode]) {
        let mut chosen = self.select_branch(env, node).map(|b| bare_branch(&b));
        while let Some(c) = &chosen {
            if matches!(c.kind(), SyntaxKind::IfGenerate | SyntaxKind::CaseGenerate) {
                chosen = self.select_branch(env, &c.clone()).map(|b| bare_branch(&b));
            } else {
                break;
            }
        }
        let Some(b) = chosen else { return };
        let label = (b.kind() == SyntaxKind::GenerateBlock)
            .then(|| ast::name_of(&b))
            .flatten();
        let name = label.unwrap_or_else(|| self.genblk(n, nodes));
        self.enter_block(env, &b, name);
    }

    fn enter_block(&mut self, env: &Env, b: &SyntaxNode, name: String) {
        let frame = self.new_frame();
        let mut block_env = env.clone();
        block_env.frames.push(frame);
        block_env.scope.push(name.clone());
        self.add_scope(&block_env, b);
        self.items(&block_env, block_items(b), false);
        self.define(env, name, Sym::GenBlock(frame));
    }

    fn standalone_block(&mut self, env: &Env, b: &SyntaxNode) {
        match ast::name_of(b) {
            Some(name) => self.enter_block(env, b, name),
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
                        st.pending.push(Pending {
                            env: env.clone(),
                            inst: node.clone(),
                            hier: hier.clone(),
                            def: d.clone(),
                        });
                    }
                }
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
                    }
                    self.record_check(env, &hier);
                }
            }
        }
    }

    fn record_check(&mut self, env: &Env, node: &SyntaxNode) {
        if let Some(st) = self.stack.last_mut() {
            st.checks.push((env.clone(), node.clone()));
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
        // Unnamed values are named by position as Yosys's own frontend does.
        let params: Vec<Param> = overrides
            .into_iter()
            .filter_map(|o| {
                let OvrVal::Value(value, ty) = o.val else {
                    return None;
                };
                let name = match (o.name, o.pos) {
                    (Some(n), _) => n,
                    (None, Some(p)) => format!("${}", p + 1),
                    (None, None) => return None,
                };
                Some(Param {
                    name,
                    value: ParamValue::Value(value, ty),
                    local: false,
                    span: o.span.unwrap_or(self.instances[parent].span),
                })
            })
            .collect();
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
        let mut ids = Vec::new();
        for (i, n) in names {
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
            for p in &params {
                self.instances[id].params.push(p.clone());
            }
            self.instances[parent].children.push(id);
            ids.push((i, id));
        }
        let all: Vec<InstanceId> = ids.iter().map(|(_, id)| *id).collect();
        if let Some(st) = self.stack.last_mut() {
            st.blackboxes.push((env.clone(), hier.clone(), all));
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
                self.define(env, name, Sym::InstArray(v));
            }
        }
    }

    fn overrides(&mut self, env: &Env, pva: &SyntaxNode) -> Vec<Override> {
        let mut out = Vec::new();
        let Some(list) = ast::child(pva, SyntaxKind::ArgList) else {
            if let Some(e) = ast::exprs(pva).into_iter().next() {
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
        if let Some(Sym::Type(t)) = self.lookup_expr(env, node) {
            return OvrVal::Type(t);
        }
        let (v, t) = self.eval_typed(env, node);
        OvrVal::Value(v, t)
    }

    /// Defparam overrides for child `name` written in `env`'s scope, and
    /// deeper defparams to hand down to it.
    fn defparams_for(&mut self, env: &Env, name: &str) -> Inherited {
        let Some(st) = self.stack.last_mut() else {
            return Vec::new();
        };
        let mut mine = Vec::new();
        let mut i = 0;
        while i < st.defparams.len() {
            let d = &st.defparams[i];
            if d.env.scope == env.scope && d.path.len() >= 2 && d.path[0] == name {
                mine.push(st.defparams.remove(i));
            } else {
                i += 1;
            }
        }
        let mut forwarded: Inherited = Vec::new();
        let mut j = 0;
        while j < st.inherited.len() {
            if st.inherited[j].0.len() >= 2 && st.inherited[j].0[0] == name {
                let (p, v, s) = st.inherited.remove(j);
                forwarded.push((p[1..].to_vec(), v, s));
            } else {
                j += 1;
            }
        }
        for d in mine {
            let v = self.ovr_value(&d.env, &d.value);
            forwarded.push((d.path[1..].to_vec(), v, d.span));
        }
        forwarded
    }

    /// Port names of a definition in declaration order, and which are
    /// interface ports.
    fn port_names(&self, def: &Definition) -> Vec<(String, bool)> {
        if let Some(list) = ast::child(&def.node, SyntaxKind::PortList) {
            return ast::children(&list, SyntaxKind::AnsiPort)
                .filter_map(|p| ast::name_of(&p).map(|n| (n, self.iface_port_type(&p).is_some())))
                .collect();
        }
        if let Some(list) = ast::child(&def.node, SyntaxKind::NonAnsiPortList) {
            return ast::children(&list, SyntaxKind::NonAnsiPort)
                .filter_map(|p| {
                    ast::name_of(&p)
                        .or_else(|| {
                            ast::exprs(&p)
                                .first()
                                .and_then(|e| ast::path_segments(e).pop())
                        })
                        .map(|n| (n, false))
                })
                .collect();
        }
        Vec::new()
    }

    fn connections(&mut self, hier: &SyntaxNode, def: &Definition) -> HashMap<String, Conn> {
        let ports = self.port_names(def);
        let mut map = HashMap::new();
        let Some(list) = ast::child(hier, SyntaxKind::ArgList) else {
            return map;
        };
        let mut pos = 0;
        let mut wildcard = false;
        for a in list.children() {
            let span = self.lib.span(&a);
            let expr = ast::exprs(&a).into_iter().next();
            match a.kind() {
                SyntaxKind::NamedArg => {
                    let Some(p) = ast::name_of(&a) else { continue };
                    if !ports.iter().any(|(n, _)| *n == p) {
                        self.diag(
                            Code::PortUnknown,
                            span,
                            format!("port '{p}' does not exist in '{}'", def.name),
                        );
                        continue;
                    }
                    let implicit = !ast::has_token(&a, SyntaxKind::LParen);
                    map.insert(
                        p,
                        Conn {
                            expr,
                            implicit,
                            span,
                        },
                    );
                }
                SyntaxKind::OrderedArg => {
                    match ports.get(pos) {
                        Some((p, _)) => {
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
            for (p, _) in &ports {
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
        let inherited = self.defparams_for(env, &name);
        let conns = self.connections(hier, def);
        let mut ifaces = HashMap::new();
        for (p, is_iface) in self.port_names(def) {
            if !is_iface {
                continue;
            }
            let binding = match conns.get(&p) {
                Some(c) => match &c.expr {
                    Some(e) => self.iface_binding(env, e),
                    None if c.implicit => match self.lookup(env, &p) {
                        Some(Sym::Instance(id)) => Some((Some(id), None)),
                        Some(Sym::IfacePort { iface, modport }) => Some((iface, modport)),
                        _ => None,
                    },
                    None => None,
                },
                None => None,
            };
            if let Some(b) = binding {
                ifaces.insert(p, b);
            }
        }
        let names = element_names(&name, self.array_indices(env, hier));
        if !self.room_for(names.len(), span) {
            return;
        }
        let mut ids = Vec::new();
        for (i, n) in names {
            let path = format!("{}.{}", self.instances[parent].path, env.qualify(&n));
            let spawn = Spawn {
                def,
                name: n,
                path,
                parent: Some(parent),
                overrides: overrides.clone(),
                ifaces: ifaces.clone(),
                span,
                inherited: inherited.clone(),
            };
            let id = if self.opts.expand || def.kind == DefKind::Interface {
                self.instantiate(spawn)
            } else {
                self.refer(spawn)
            };
            ids.push((i, id));
        }
        let first = ids.first().map(|(_, id)| *id);
        let count = ids.len();
        let all: Vec<InstanceId> = ids.iter().map(|(_, id)| *id).collect();
        self.define_instances(env, name.clone(), ids);
        if let Some(first) = first {
            self.check_connections(env, hier, &conns, first, count, &name);
            self.lower_connections(env, &conns, &all);
        }
    }

    fn iface_binding(
        &mut self,
        env: &Env,
        e: &SyntaxNode,
    ) -> Option<(Option<InstanceId>, Option<String>)> {
        match self.resolve(env, e)? {
            crate::check::Res::Instance(id, mp) => Some((Some(id), mp)),
            _ => None,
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
    Sym::Const {
        value: Value::Logic(LogicVec::from_i64(32, val, true)),
        ty: Rc::new(Ty::integer()),
    }
}

fn block_items(b: &SyntaxNode) -> Vec<SyntaxNode> {
    if b.kind() == SyntaxKind::GenerateBlock {
        b.children().collect()
    } else {
        vec![b.clone()]
    }
}

fn member_path(e: &SyntaxNode) -> Option<Vec<String>> {
    match e.kind() {
        SyntaxKind::NameExpr => Some(ast::path_segments(e)),
        SyntaxKind::MemberExpr => {
            let mut p = member_path(&ast::exprs(e).into_iter().next()?)?;
            p.push(ast::name_of(e)?);
            Some(p)
        }
        _ => None,
    }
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
            SyntaxKind::Instantiation => out.extend(
                ast::children(n, SyntaxKind::HierInstance).filter_map(|h| ast::name_of(&h)),
            ),
            SyntaxKind::LoopGenerate
            | SyntaxKind::IfGenerate
            | SyntaxKind::CaseGenerate
            | SyntaxKind::GenerateBlock => {
                for b in n
                    .descendants()
                    .filter(|d| d.kind() == SyntaxKind::GenerateBlock)
                {
                    out.extend(ast::name_of(&b));
                }
            }
            _ => {}
        }
    }
    out
}

pub(crate) fn direction_of(node: &SyntaxNode) -> Option<Direction> {
    ast::tokens(node).find_map(|t| match t.kind() {
        SyntaxKind::KwInput => Some(Direction::In),
        SyntaxKind::KwOutput => Some(Direction::Out),
        SyntaxKind::KwInout => Some(Direction::InOut),
        SyntaxKind::KwRef => Some(Direction::Ref),
        _ => None,
    })
}

/// LRM 6.6.3: `wor` and `trior` (true), `wand` and `triand` (false).
fn wired_of(node: &SyntaxNode) -> Option<bool> {
    use SyntaxKind::*;
    ast::tokens(node).find_map(|t| match t.kind() {
        KwWor | KwTrior => Some(true),
        KwWand | KwTriand => Some(false),
        _ => None,
    })
}

fn has_net_type(node: &SyntaxNode) -> bool {
    use SyntaxKind::*;
    ast::tokens(node).any(|t| {
        matches!(
            t.kind(),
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
        ast::first_token(dt).map(|t| t.kind()),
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

pub(crate) fn values_match(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Logic(x), Value::Logic(y)) => {
            let w = x.width().max(y.width());
            let signed = x.is_signed() && y.is_signed();
            let x = x.clone().resize(w).with_signed(signed);
            let y = y.clone().resize(w).with_signed(signed);
            x.case_eq(&y).to_bool() == Some(true)
        }
        (Value::Real(x), Value::Real(y)) => x == y,
        (Value::Str(x), Value::Str(y)) => x == y,
        _ => false,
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
            _ => {
                let n = t.unpacked_sizes().first().copied().unwrap_or(0) as usize;
                let x = convert(Value::Logic(LogicVec::xs(elem.width().max(1))), &elem);
                Value::Array(vec![x; n.min(MAX_ITERATIONS)])
            }
        };
    }
    if t.is_real() {
        return match v {
            Value::Logic(l) => Value::Real(to_f64(&l)),
            other => other,
        };
    }
    if t.is_string() || !t.is_integral() {
        return v;
    }
    let l = match v {
        Value::Logic(l) => l,
        Value::Real(r) => LogicVec::from_i64(64, r.round() as i64, true),
        Value::Str(s) => crate::eval::string_bits(&s),
        Value::Array(_) => LogicVec::xs(t.width().max(1)),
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

pub(crate) fn to_f64(l: &LogicVec) -> f64 {
    match l.to_bigint() {
        Some(b) => b.to_string().parse().unwrap_or(f64::NAN),
        None => f64::NAN,
    }
}

fn is_string_literal(e: &SyntaxNode) -> bool {
    match e.kind() {
        SyntaxKind::ParenExpr => ast::exprs(e).first().is_some_and(is_string_literal),
        SyntaxKind::LiteralExpr => {
            ast::first_token(e).is_some_and(|t| t.kind() == SyntaxKind::StringLiteral)
        }
        _ => false,
    }
}

/// LRM 6.20.2: a parameter without a type takes the type of its value, so a
/// string literal makes it a packed value.
pub(crate) fn packed_string(v: Value, t: Ty) -> (Value, Ty) {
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
fn element_names(name: &str, indices: Option<Vec<Vec<i64>>>) -> Vec<(Option<Vec<i64>>, String)> {
    match indices {
        Some(v) => v
            .into_iter()
            .map(|ix| {
                let n: String = ix.iter().map(|i| format!("[{i}]")).collect();
                (Some(ix), format!("{name}{n}"))
            })
            .collect(),
        None => vec![(None, name.to_string())],
    }
}
