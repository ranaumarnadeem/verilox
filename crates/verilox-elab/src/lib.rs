// SPDX-License-Identifier: Apache-2.0
//! Elaboration: the instance tree with resolved parameters, unrolled
//! generate blocks, ports and signals

mod check;
mod dump;
mod elab;
mod eval;
mod inline;
pub mod ir;
mod list;
mod lower;
mod methods;
mod pattern;
mod range;
mod readmem;
mod scope;
mod ty;
mod udp;
mod unroll;

use std::collections::HashMap;
use std::fmt;
use std::ops::{Index, IndexMut};
use std::path::PathBuf;

use la_arena::{Idx, RawIdx};
use verilox_const::LogicVec;
use verilox_diag::Diagnostic;
use verilox_hir::internal::with_stack;
use verilox_hir::Library;
use verilox_span::internal::{drop_on_large_stack, on_large_stack};
use verilox_span::{FileId, Span};
use verilox_syntax::internal::SyntaxNodePtr;
use verilox_syntax::SyntaxNode;

pub use dump::{to_json, to_text};
pub use ir::SignalId;
pub use list::List;
pub use scope::Modport;
pub use ty::{Base, Member, Ty, Value};

/// Identifies an instance of the [`Design`] that produced it.
///
/// The value is opaque and valid only for that design; its number is not
/// stable across runs or versions. Using it with another design is a logic
/// error that may panic or give wrong results, but is never undefined
/// behavior.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct InstanceId(Idx<Instance>);

impl fmt::Debug for InstanceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "InstanceId({})", u32::from(self.0.into_raw()))
    }
}

impl InstanceId {
    fn slot(self) -> usize {
        u32::from(self.0.into_raw()) as usize
    }

    fn from_slot(slot: usize) -> InstanceId {
        InstanceId(Idx::from_raw(RawIdx::from(slot as u32)))
    }
}

/// The instances of a design, indexed by [`InstanceId`]. Stored in chunks
/// so that a large design never moves its instances to grow.
#[derive(Debug, Default)]
pub(crate) struct Instances {
    chunks: Vec<Vec<Instance>>,
    len: usize,
}

// Statements and expressions nest as deep as the chains in the source.
impl Clone for Instances {
    fn clone(&self) -> Instances {
        on_large_stack(|| Instances {
            chunks: self.chunks.clone(),
            len: self.len,
        })
    }
}

impl Drop for Instances {
    fn drop(&mut self) {
        if self.len > 0 {
            drop_on_large_stack(std::mem::take(&mut self.chunks));
        }
    }
}

const CHUNK: usize = 1024;

impl Instances {
    pub(crate) fn alloc(&mut self, inst: Instance) -> InstanceId {
        if self.len.is_multiple_of(CHUNK) {
            self.chunks.push(Vec::with_capacity(CHUNK));
        }
        if let Some(chunk) = self.chunks.last_mut() {
            chunk.push(inst);
        }
        self.len += 1;
        InstanceId::from_slot(self.len - 1)
    }

    pub(crate) fn len(&self) -> usize {
        self.len
    }

    pub(crate) fn get(&self, id: InstanceId) -> Option<&Instance> {
        let slot = id.slot();
        self.chunks.get(slot / CHUNK)?.get(slot % CHUNK)
    }

    pub(crate) fn iter(&self) -> impl ExactSizeIterator<Item = (InstanceId, &Instance)> + '_ {
        (0..self.len).map(|slot| {
            let id = InstanceId::from_slot(slot);
            (id, &self[id])
        })
    }
}

impl Index<InstanceId> for Instances {
    type Output = Instance;

    fn index(&self, id: InstanceId) -> &Instance {
        let slot = id.slot();
        &self.chunks[slot / CHUNK][slot % CHUNK]
    }
}

impl IndexMut<InstanceId> for Instances {
    fn index_mut(&mut self, id: InstanceId) -> &mut Instance {
        let slot = id.slot();
        &mut self.chunks[slot / CHUNK][slot % CHUNK]
    }
}

/// Elaboration settings. Start from `Options::default()` and set fields.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Options {
    /// Top modules; empty to pick every module that is never instantiated.
    pub tops: Vec<String>,
    /// Treat undefined modules as black-box cells instead of errors.
    pub blackbox_unknown: bool,
    /// Most instances the design may have, counting each generate block a
    /// loop creates; `None` for 2^20.
    pub max_instances: Option<usize>,
    /// Elaborate what is inside every instance, the default. Otherwise each
    /// module is elaborated once for each set of parameter values and each
    /// meaning of the names that reach an instance above it, and its
    /// instances refer to it with [`Instance::module`].
    pub expand: bool,
    /// Paths of the source files. `$readmemh` and `$readmemb` look for a
    /// relative file name in the folder of the file that calls them.
    pub files: HashMap<FileId, PathBuf>,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            tops: Vec::new(),
            blackbox_unknown: false,
            max_instances: None,
            expand: true,
            files: HashMap::new(),
        }
    }
}

/// What an instance is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum InstanceKind {
    /// Module instance.
    Module,
    /// Interface instance.
    Interface,
    /// Instance of an undefined cell.
    Blackbox,
}

impl InstanceKind {
    /// Name used in dumps: `module`, `interface` or `blackbox`.
    pub fn as_str(self) -> &'static str {
        match self {
            InstanceKind::Module => "module",
            InstanceKind::Interface => "interface",
            InstanceKind::Blackbox => "blackbox",
        }
    }
}

/// Port direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// `input`.
    In,
    /// `output`.
    Out,
    /// `inout`.
    InOut,
    /// `ref`.
    Ref,
    /// Interface port.
    Interface,
}

impl Direction {
    /// `input`, `output`, `inout`, `ref` or `interface`.
    pub fn as_str(self) -> &'static str {
        match self {
            Direction::In => "input",
            Direction::Out => "output",
            Direction::InOut => "inout",
            Direction::Ref => "ref",
            Direction::Interface => "interface",
        }
    }
}

/// Whether a signal is a net or a variable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SignalKind {
    /// Net, such as `wire` or an input port.
    Net,
    /// Variable.
    Var,
}

impl SignalKind {
    /// Name used in dumps: `net` or `var`.
    pub fn as_str(self) -> &'static str {
        match self {
            SignalKind::Net => "net",
            SignalKind::Var => "var",
        }
    }
}

/// A resolved parameter value.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum ParamValue {
    /// Value parameter with its type.
    Value(Value, Ty),
    /// Type parameter.
    Type(Ty),
}

impl ParamValue {
    /// The value as SystemVerilog writes it, or the type.
    pub fn display(&self) -> String {
        match self {
            ParamValue::Value(v, _) => v.display(),
            ParamValue::Type(t) => t.display(),
        }
    }
}

/// A parameter of an instance.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Param {
    /// Name.
    pub name: String,
    /// Resolved value.
    pub value: ParamValue,
    /// Declared `localparam`.
    pub local: bool,
    /// Declaration.
    pub span: Span,
}

/// A port of an instance.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Port {
    /// Name.
    pub name: String,
    /// Direction.
    pub direction: Direction,
    /// Type; `None` for interface ports.
    pub ty: Option<Ty>,
    /// Declaration.
    pub span: Span,
}

/// A net or variable of an instance.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Signal {
    /// Name relative to the instance, with generate scopes: `g[0].t`.
    pub name: String,
    /// Net or variable.
    pub kind: SignalKind,
    /// Type with explicit width and signedness.
    pub ty: Ty,
    /// Created implicitly by a use (LRM 6.10).
    pub implicit: bool,
    /// Declaration.
    pub span: Span,
}

/// An instantiated generate block.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Scope {
    /// Name relative to the instance: `g[0].even`.
    pub name: String,
    /// The block.
    pub span: Span,
}

/// A design element placed in a scope of an instance, for later analysis.
#[derive(Clone, Debug)]
#[doc(hidden)]
pub struct Item {
    /// The item node: continuous assignment, procedural block, instance.
    pub node: SyntaxNodePtr,
    /// Index in [`Library::units`](verilox_hir::Library::units) of its file.
    pub unit: usize,
    /// Generate scope relative name; empty at the instance's top level.
    pub scope: String,
    /// Genvars and localparams of the enclosing generate blocks, by name,
    /// with the type unless it is a plain vector.
    pub consts: Vec<(String, Value, Option<Box<Ty>>)>,
}

impl Item {
    /// The item node in `lib`, the library the design was elaborated from
    /// or one built from the same parses.
    pub fn node(&self, lib: &verilox_hir::Library) -> Option<SyntaxNode> {
        self.node.try_to_node(&lib.units.get(self.unit)?.root)
    }
}

/// An instance in the elaborated hierarchy.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Instance {
    /// Instance name, with the index for array elements: `u[2]`.
    pub name: String,
    /// Hierarchical path: `top.g[0].u`.
    pub path: String,
    /// Definition name.
    pub definition: String,
    /// What the instance is.
    pub kind: InstanceKind,
    /// Parent instance.
    pub parent: Option<InstanceId>,
    /// Child instances in elaboration order.
    pub children: Vec<InstanceId>,
    /// Parameters in declaration order.
    pub params: List<Param>,
    /// Ports in declaration order.
    pub ports: List<Port>,
    /// Generate blocks in elaboration order.
    pub scopes: List<Scope>,
    /// Nets and variables in declaration order.
    pub signals: List<Signal>,
    /// Modports of an interface.
    pub modports: List<Modport>,
    pub(crate) items: List<Item>,
    /// Types, parameters, functions, tasks and imports of generate blocks.
    pub(crate) block_decls: List<Item>,
    /// Values input ports have when they are not connected (LRM 23.2.2.4).
    pub(crate) port_defaults: List<(String, LogicVec)>,
    /// The interface instance each interface port is bound to, and the
    /// modport it is used through.
    pub(crate) interface_ports: List<(String, InstanceId, Option<String>)>,
    /// Nets whose drivers combine: `wor`/`trior` (true) and `wand`/`triand`.
    pub(crate) wired: List<(String, bool)>,
    /// Continuous assignments and procedural blocks, references resolved.
    pub processes: Vec<ir::Process>,
    /// The functions the processes call, each lowered once.
    pub functions: Vec<ir::Function>,
    /// Port connections, as expressions in the parent.
    pub connections: Vec<ir::Connection>,
    /// The module that holds the children and processes of this instance, in
    /// a design that is not expanded.
    pub module: Option<InstanceId>,
    /// Instantiation, or the definition for tops.
    pub span: Span,
}

impl Instance {
    pub(crate) fn new(
        name: String,
        path: String,
        definition: String,
        kind: InstanceKind,
        parent: Option<InstanceId>,
        span: Span,
    ) -> Instance {
        Instance {
            name,
            path,
            definition,
            kind,
            parent,
            children: Vec::new(),
            params: List::default(),
            ports: List::default(),
            scopes: List::default(),
            signals: List::default(),
            modports: List::default(),
            items: List::default(),
            block_decls: List::default(),
            port_defaults: List::default(),
            interface_ports: List::default(),
            wired: List::default(),
            processes: Vec::new(),
            functions: Vec::new(),
            connections: Vec::new(),
            module: None,
            span,
        }
    }

    pub(crate) fn default_of(&self, port: &str) -> Option<&LogicVec> {
        let mut defaults = self.port_defaults.iter();
        defaults.find(|(name, _)| name == port).map(|(_, v)| v)
    }

    /// The signal named `name`, relative to the instance.
    pub fn signal(&self, name: &str) -> Option<&Signal> {
        self.signals.iter().find(|s| s.name == name)
    }

    /// The port named `name`.
    pub fn port(&self, name: &str) -> Option<&Port> {
        self.ports.iter().find(|p| p.name == name)
    }

    /// Key that is equal for instances of the same definition with the same
    /// parameter values; localparams follow from those and are left out.
    pub fn specialization(&self) -> String {
        let mut key = self.definition.clone();
        for p in self.params.iter().filter(|p| !p.local) {
            key.push(' ');
            key.push_str(&p.name);
            key.push('=');
            key.push_str(&p.value.display());
        }
        key
    }
}

/// The elaborated design. Index it with an [`InstanceId`] for an instance.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Design {
    instances: Instances,
    /// Top-level instances in name order.
    pub tops: Vec<InstanceId>,
    /// Elaborated with [`Options::expand`].
    pub expanded: bool,
    /// Elaboration diagnostics.
    pub diagnostics: Vec<Diagnostic>,
}

impl Index<InstanceId> for Design {
    type Output = Instance;

    fn index(&self, id: InstanceId) -> &Instance {
        &self.instances[id]
    }
}

impl Design {
    /// The instance `id`, or `None` when `id` is not from this design.
    pub fn instance(&self, id: InstanceId) -> Option<&Instance> {
        self.instances.get(id)
    }

    /// Every instance with its ID, in creation order.
    pub fn instances(&self) -> impl ExactSizeIterator<Item = (InstanceId, &Instance)> + '_ {
        self.instances.iter()
    }

    /// Instances in depth-first order, children by path. In a design that is
    /// not expanded, each module is followed by its instances.
    pub fn preorder(&self) -> Vec<InstanceId> {
        let mut out = Vec::new();
        let roots = self.instances().filter(|(_, i)| i.parent.is_none());
        let mut stack: Vec<InstanceId> = roots.map(|(id, _)| id).collect();
        stack.reverse();
        while let Some(id) = stack.pop() {
            out.push(id);
            let mut kids = self[id].children.clone();
            kids.sort_by(|a, b| self[*b].path.cmp(&self[*a].path));
            stack.extend(kids);
        }
        out
    }

    /// The instance at hierarchical path `path`.
    pub fn find(&self, path: &str) -> Option<InstanceId> {
        self.instances
            .iter()
            .find(|(_, i)| i.path == path)
            .map(|(id, _)| id)
    }

    /// The signal at hierarchical path `path`, such as `top.u0.g[1].y`: the
    /// longest instance path that prefixes it, then the signal name relative
    /// to that instance.
    pub fn find_signal(&self, path: &str) -> Option<SignalId> {
        let mut best: Option<(usize, SignalId)> = None;
        for (id, inst) in self.instances.iter() {
            let Some(rest) = path
                .strip_prefix(inst.path.as_str())
                .and_then(|r| r.strip_prefix('.'))
            else {
                continue;
            };
            if let Some(index) = inst.signals.iter().position(|s| s.name == rest) {
                if best.is_none_or(|(len, _)| inst.path.len() > len) {
                    best = Some((inst.path.len(), SignalId::new(id, index)));
                }
            }
        }
        best.map(|(_, s)| s)
    }
}

/// Elaborates the definitions of `lib`.
pub fn elaborate(lib: &Library, options: &Options) -> Design {
    with_stack(lib, |lib| elab::Elab::new(lib, options, true).run())
}

/// Items that sibling crates use. Not part of the API.
#[doc(hidden)]
pub mod internal {
    use verilox_const::LogicVec;
    use verilox_hir::internal::with_stack;
    use verilox_hir::Library;

    use crate::{Design, InstanceId, Options};

    pub use crate::lower::{pull, supply};
    pub use crate::range::Range;
    pub use crate::ty::logic_text;
    pub use crate::Item;

    /// [`elaborate`](crate::elaborate) without copying equal instances.
    pub fn elaborate_each(lib: &Library, options: &Options) -> Design {
        with_stack(lib, |lib| crate::elab::Elab::new(lib, options, false).run())
    }

    /// Typedef name of the element of a packed array, and the number of
    /// packed dimensions over it.
    pub fn elem_name(ty: &crate::Ty) -> Option<(&str, usize)> {
        ty.elem_name.as_ref().map(|e| (e.0.as_str(), e.1 as usize))
    }

    /// How many of the last unpacked dimensions are part of the typedef.
    pub fn name_dims(ty: &crate::Ty) -> usize {
        ty.name_dims as usize
    }

    /// Whether a structure or union type is `packed`.
    pub fn is_packed(ty: &crate::Ty) -> bool {
        ty.is_packed
    }

    /// Position of an instance in [`Design::instances`].
    pub fn position(id: InstanceId) -> usize {
        id.slot()
    }

    /// The instance at a position in [`Design::instances`].
    pub fn instance_at(position: usize) -> InstanceId {
        InstanceId::from_slot(position)
    }

    /// The value an input port has when it is not connected.
    pub fn port_default<'a>(inst: &'a crate::Instance, port: &str) -> Option<&'a LogicVec> {
        inst.default_of(port)
    }

    /// Whether the net `name` of `inst` is wired-or (true) or wired-and
    /// (false), as `wor` and `wand` declare (LRM 6.6.3).
    pub fn wired(inst: &crate::Instance, name: &str) -> Option<bool> {
        inst.wired
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, or)| *or)
    }

    /// The interface instance an interface port of `inst` is bound to.
    pub fn port_interface(inst: &crate::Instance, port: &str) -> Option<InstanceId> {
        inst.interface_ports
            .iter()
            .find(|(p, _, _)| p == port)
            .map(|(_, i, _)| *i)
    }

    /// The modport an interface port of `inst` is used through.
    pub fn port_modport<'a>(inst: &'a crate::Instance, port: &str) -> Option<&'a str> {
        inst.interface_ports
            .iter()
            .find(|(p, _, _)| p == port)
            .and_then(|(_, _, m)| m.as_deref())
    }

    /// Items of the body of `inst`, generate blocks unrolled.
    pub fn items(inst: &crate::Instance) -> &[Item] {
        &inst.items
    }

    /// Types, parameters, functions, tasks and imports that the generate
    /// blocks of `inst` declare, in elaboration order.
    pub fn block_decls(inst: &crate::Instance) -> &[Item] {
        &inst.block_decls
    }
}
