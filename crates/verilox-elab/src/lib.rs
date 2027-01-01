// SPDX-License-Identifier: Apache-2.0
//! Elaboration: the instance tree with resolved parameters, unrolled
//! generate blocks, ports and signals

mod check;
mod cover;
mod dump;
mod elab;
mod equal;
mod eval;
mod inline;
pub mod ir;
mod lint;
mod list;
mod lower;
mod methods;
mod nesting;
mod pattern;
mod pulls;
mod range;
mod readmem;
mod release;
mod repeat;
mod scope;
mod statics;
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

    fn key(&self) -> String {
        match self {
            // The members of a structure depend on its type.
            ParamValue::Value(v, t) if !t.members.is_empty() => {
                format!("{}:{}", v.key(), t.key())
            }
            ParamValue::Value(v, _) => v.key(),
            ParamValue::Type(t) => t.key(),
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
    /// Attributes of the declaration.
    pub attributes: List<Attribute>,
    /// Declaration.
    pub span: Span,
}

/// An attribute of a declaration or an instance: `(* keep = 1 *)`
/// (LRM 5.12).
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Attribute {
    /// Name.
    pub name: String,
    /// Value; `1'b1` for an attribute without one.
    pub value: Value,
}

/// A net or variable of an instance.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Signal {
    /// Name relative to the instance, with generate scopes: `g[0].t`. A
    /// signal `b` of a module whose port `b` stands for something else, as in
    /// `.b({a, b})`, is `b$inner`.
    pub name: String,
    /// Net or variable.
    pub kind: SignalKind,
    /// Type with explicit width and signedness.
    pub ty: Ty,
    /// Created implicitly by a use (LRM 6.10).
    pub implicit: bool,
    /// Attributes of the declaration, or of the declaration of its port.
    pub attributes: List<Attribute>,
    /// Declaration.
    pub span: Span,
    /// How many of the last names in `name` lead into a named block of a
    /// procedure that declares it: 2 for `cnt` of `g[0].blk.cnt`.
    pub(crate) in_block: usize,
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
#[derive(Clone, Debug, PartialEq)]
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

/// An interface port, or an element of an array of them, and what it is
/// bound to.
#[derive(Clone, Debug, PartialEq)]
#[doc(hidden)]
pub struct BoundPort {
    /// Port name.
    pub port: String,
    /// Index of the element, empty for a port that is no array.
    pub index: Vec<i64>,
    /// The interface instance.
    pub interface: InstanceId,
    /// The modport it is used through.
    pub modport: Option<String>,
}

impl BoundPort {
    /// The port as the module names it: `b` or `b[1]`.
    pub fn name(&self) -> String {
        elab::element_name(&self.port, &self.index)
    }
}

/// Nets that are one net: a port and its port expression (LRM 23.2.2.1), the
/// terminals of a `tran` (28.8), or two nets of an `alias` (10.11).
#[doc(hidden)]
#[derive(Clone, Debug)]
pub struct Joined {
    /// The nets of each side, the one with the highest bits first.
    pub sides: [Vec<ir::Expr>; 2],
    pub span: Span,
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
    /// The ports that stand for an expression, in order, and the name here of
    /// a signal that the module declares with the name of the port.
    pub(crate) inner_names: List<(String, String)>,
    /// Values input ports have when they are not connected (LRM 23.2.2.4).
    pub(crate) port_defaults: List<(String, LogicVec)>,
    /// What `` `unconnected_drive`` gives input ports that are left open.
    pub(crate) open_inputs: Option<bool>,
    /// Input ports that are `tri0` or `tri1` (true).
    pub(crate) pulled_ports: List<(String, bool)>,
    /// The interface ports and elements of arrays of them that are bound.
    pub(crate) interface_ports: List<BoundPort>,
    /// Nets that are one net.
    pub(crate) joined: Vec<Joined>,
    /// Nets whose drivers combine: `wor`/`trior` (true) and `wand`/`triand`.
    pub(crate) wired: List<(String, bool)>,
    /// The numbers of the nets that a pull keeps from being z.
    pub(crate) held: List<usize>,
    /// Continuous assignments and procedural blocks, references resolved.
    pub processes: Vec<ir::Process>,
    /// The functions the processes call, each lowered once.
    pub functions: Vec<ir::Function>,
    /// Port connections, as expressions in the parent.
    pub connections: Vec<ir::Connection>,
    /// The module that holds the children and processes of this instance, in
    /// a design that is not expanded.
    pub module: Option<InstanceId>,
    /// For such a module, the one it was elaborated in and the path of its
    /// instance there. Names it finds above mean what they mean from there.
    pub(crate) around: Option<Box<(InstanceId, String)>>,
    /// Attributes of the instantiation.
    pub attributes: List<Attribute>,
    /// Attributes of the definition.
    pub module_attributes: List<Attribute>,
    pub(crate) definition_span: Option<Span>,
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
            inner_names: List::default(),
            port_defaults: List::default(),
            open_inputs: None,
            pulled_ports: List::default(),
            interface_ports: List::default(),
            joined: Vec::new(),
            wired: List::default(),
            held: List::default(),
            processes: Vec::new(),
            functions: Vec::new(),
            connections: Vec::new(),
            module: None,
            around: None,
            attributes: List::default(),
            module_attributes: List::default(),
            definition_span: None,
            span,
        }
    }

    /// The name here of a signal that the module declares as `name`. Ports
    /// have a name space of their own (LRM 23.2.2.1), but the net of a port
    /// has the name of the port here.
    pub(crate) fn inner_name<'n>(&'n self, name: &'n str) -> &'n str {
        let names = &self.inner_names;
        let at = names.binary_search_by(|(port, _)| port.as_str().cmp(name));
        at.map_or(name, |k| &names[k].1)
    }

    pub(crate) fn default_of(&self, port: &str) -> Option<&LogicVec> {
        let mut defaults = self.port_defaults.iter();
        defaults.find(|(name, _)| name == port).map(|(_, v)| v)
    }

    pub(crate) fn pull_of(&self, port: &str) -> Option<bool> {
        let mut pulled = self.pulled_ports.iter();
        pulled.find(|(name, _)| name == port).map(|(_, high)| *high)
    }

    /// Whether the bits of an input port are 1 or 0 when an instance leaves
    /// it open.
    pub(crate) fn open_input(&self, port: &Port) -> Option<bool> {
        let open = self.pull_of(&port.name).or(self.open_inputs);
        open.filter(|_| port.direction == Direction::In && port.ty.is_some())
    }

    /// `path`, of something in this instance, seen from it.
    pub(crate) fn relative<'p>(&self, path: &'p str) -> &'p str {
        let below = path.strip_prefix(self.path.as_str());
        below.and_then(|p| p.strip_prefix('.')).unwrap_or("")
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
        self.with_params(ParamValue::key)
    }

    /// The definition name with the parameters that are not local, written by
    /// `text`.
    pub(crate) fn with_params(&self, text: fn(&ParamValue) -> String) -> String {
        let mut key = self.definition.clone();
        for p in self.params.iter().filter(|p| !p.local) {
            key.push(' ');
            key.push_str(&p.name);
            key.push('=');
            key.push_str(&text(&p.value));
        }
        key
    }
}

/// The elaborated design. Index it with an [`InstanceId`] for an instance.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Design {
    instances: Instances,
    /// Which instances were made as copies, in order.
    copies: Vec<elab::Copied>,
    /// Top-level instances, in the order of [`Options::tops`] or by name when
    /// that is empty.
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
    /// The instance that was elaborated where `id` is a copy.
    fn original(&self, mut id: InstanceId) -> InstanceId {
        while let Some((_, source)) = elab::Copied::find(&self.copies, id) {
            id = source;
        }
        id
    }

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
    elab::run(lib, options, true)
}

/// Items that sibling crates use. Not part of the API.
#[doc(hidden)]
pub mod internal {
    use verilox_const::LogicVec;
    use verilox_hir::Library;

    use crate::ir::Connection;
    use crate::{Design, Instance, InstanceId, Options, Port};

    pub use crate::cover::{covers_all, declared_full};
    pub use crate::elab::{item_names, MAX_INSTANCES};
    pub use crate::equal::{interfaces_behind, same_contents};
    pub use crate::lower::{pull, supply};
    pub use crate::nesting::{is_deep, Tree};
    pub use crate::range::Range;
    pub use crate::release::{contents, subtree, Releases};
    pub use crate::ty::{logic_text, quoted};
    pub use crate::{BoundPort, Item, Joined};

    /// The nets of an instance that are one net.
    pub fn joined(inst: &Instance) -> &[Joined] {
        &inst.joined
    }

    /// [`elaborate`](crate::elaborate) without copying equal instances.
    pub fn elaborate_each(lib: &Library, options: &Options) -> Design {
        crate::elab::run(lib, options, false)
    }

    /// The connections of an instance with their ports and the numbers of the
    /// signals of the ports. Most are in the order of the ports, so what
    /// follows the last one found is looked at first.
    pub fn connected(
        inst: &Instance,
    ) -> impl Iterator<Item = (&Connection, Option<&Port>, Option<usize>)> {
        fn find<T>(list: &[T], next: &mut usize, is: impl Fn(&T) -> bool) -> Option<usize> {
            let near = list.get(*next).is_some_and(&is).then_some(*next);
            let at = near.or_else(|| list.iter().position(is))?;
            *next = at + 1;
            Some(at)
        }
        let (mut port, mut signal) = (0, 0);
        inst.connections.iter().map(move |c| {
            let at = find(&inst.ports, &mut port, |p| *p.name == *c.port);
            let wire = find(&inst.signals, &mut signal, |s| *s.name == *c.port);
            (c, at.and_then(|k| inst.ports.get(k)), wire)
        })
    }

    /// Typedef name of the element of a packed array, and the number of
    /// packed dimensions over it.
    pub fn elem_name(ty: &crate::Ty) -> Option<(&str, usize)> {
        ty.elem_name.as_ref().map(|e| (e.0.as_str(), e.1 as usize))
    }

    /// The elements of a constant of the unpacked array type `ty`, or the
    /// members of one of an unpacked structure type, with their types.
    pub fn parts(value: &crate::Value, ty: &crate::Ty) -> Option<Vec<(crate::Value, crate::Ty)>> {
        use crate::eval::{select_elem, unflatten};
        let bits = crate::lower::flatten(value);
        if ty.unpacked.is_empty() {
            let packed = is_packed(ty) || ty.base != crate::Base::Struct || !ty.packed.is_empty();
            let bits = bits.filter(|_| !packed)?;
            let part = |m: &crate::Member| {
                let width = crate::lower::total_width(&m.ty);
                let bits = bits.part_select(Some(i64::from(m.offset)), width);
                (unflatten(&bits, &m.ty), m.ty.clone())
            };
            return Some(ty.members.iter().map(part).collect());
        }
        let items = match (value, bits) {
            (crate::Value::Array(items), _) => items.clone(),
            (_, Some(bits)) => match unflatten(&bits, ty) {
                crate::Value::Array(items) => items,
                _ => return None,
            },
            _ => return None,
        };
        let elem = select_elem(ty);
        Some(items.into_iter().map(|v| (v, elem.clone())).collect())
    }

    /// The bits of a constant, those of the leftmost element highest.
    pub fn bits(value: &crate::Value) -> Option<verilox_const::LogicVec> {
        crate::lower::flatten(value)
    }

    /// What a member of a variable starts with (LRM 7.2.2).
    pub fn member_default(member: &crate::Member) -> Option<&crate::Value> {
        member.default.as_ref()
    }

    /// Whether what is left of `ty` after its outermost `dims` packed
    /// dimensions are selected is signed (LRM 7.4.1).
    pub fn is_element_signed(ty: &crate::Ty, dims: usize) -> bool {
        match dims.checked_sub(1) {
            Some(k) => k < 64 && ty.elem_signs >> k & 1 != 0,
            None => ty.signed,
        }
    }

    /// How many of the last unpacked dimensions are part of the typedef.
    pub fn name_dims(ty: &crate::Ty) -> usize {
        ty.name_dims as usize
    }

    /// Whether a structure or union type is `packed`.
    pub fn is_packed(ty: &crate::Ty) -> bool {
        ty.is_packed
    }

    /// Whether a type has a queue, dynamic or associative dimension, which
    /// `unpacked` leaves out.
    pub fn is_resizable(ty: &crate::Ty) -> bool {
        ty.resizable
    }

    /// Position of an instance in [`Design::instances`].
    pub fn position(id: InstanceId) -> usize {
        id.slot()
    }

    /// The instance at a position in [`Design::instances`].
    pub fn instance_at(position: usize) -> InstanceId {
        InstanceId::from_slot(position)
    }

    /// The name of a signal as the design writes it: a variable of a block in
    /// a procedure is named by the path to it.
    pub fn block_path(signal: &crate::Signal) -> Option<(&str, &str)> {
        let dots = signal.name.rmatch_indices('.');
        let at = dots.map(|(i, _)| i).nth(signal.in_block.checked_sub(2)?)?;
        Some((&signal.name[..at], &signal.name[at + 1..]))
    }

    /// The name in `inst` of a signal that its module declares as `name`.
    pub fn inner_name<'n>(inst: &'n crate::Instance, name: &'n str) -> &'n str {
        inst.inner_name(name)
    }

    /// Whether an input port is 1 or 0 when an instance leaves it open, when
    /// its net type or a directive says so.
    pub fn open_input(inst: &crate::Instance, port: &crate::Port) -> Option<bool> {
        inst.open_input(port)
    }

    /// The value an input port has when it is not connected.
    pub fn port_default<'a>(inst: &'a crate::Instance, port: &str) -> Option<&'a LogicVec> {
        inst.default_of(port)
    }

    /// The definition of `inst`, or the instantiation of a black box.
    pub fn definition_span(inst: &crate::Instance) -> verilox_span::Span {
        inst.definition_span.unwrap_or(inst.span)
    }

    /// Whether the net `name` of `inst` is wired-or (true) or wired-and
    /// (false), as `wor` and `wand` declare (LRM 6.6.3).
    pub fn wired(inst: &crate::Instance, name: &str) -> Option<bool> {
        inst.wired
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, or)| *or)
    }

    /// The arrays of undefined modules among the children of `id`: for each
    /// element its position from the right and the number of elements.
    pub fn cell_arrays(design: &Design, id: InstanceId) -> Vec<(InstanceId, u32, u32)> {
        // The elements are next to each other, the leftmost first.
        let array = |id: InstanceId| {
            let c = &design[id];
            (c.span, c.path.strip_suffix(c.name.as_str()))
        };
        let children = &design[id].children;
        let groups = children.chunk_by(|a, b| array(*a) == array(*b));
        let unknown =
            |g: &&[InstanceId]| g.len() > 1 && design[g[0]].kind == crate::InstanceKind::Blackbox;
        let elements = |g: &[InstanceId]| {
            let count = g.len() as u32;
            let places = (0..count).rev();
            let of: Vec<_> = g.iter().zip(places).map(|(&c, k)| (c, k, count)).collect();
            of
        };
        groups.filter(unknown).flat_map(elements).collect()
    }

    /// Path of an instance below one above it, empty for that one.
    pub fn path_below(design: &Design, id: InstanceId, above: InstanceId) -> &str {
        design[above].relative(&design[id].path)
    }

    /// The interface ports of `inst` that are bound.
    pub fn interface_ports(inst: &crate::Instance) -> &[BoundPort] {
        &inst.interface_ports
    }

    /// The instance around `id` and the path of `id` from there. In a design
    /// that is not expanded these are of the first instance of the module.
    pub fn around(design: &Design, id: InstanceId) -> Option<(InstanceId, &str)> {
        let inst = &design[id];
        if let Some(around) = &inst.around {
            return Some((around.0, &around.1));
        }
        let parent = inst.parent?;
        Some((parent, design[parent].relative(&inst.path)))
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
