// SPDX-License-Identifier: Apache-2.0
//! The modules of a design as nets and instances, and their Verilog.
//!
//! A module has its nets, instances and assignments between nets. What else it
//! does, such as an `always` block, is text that names the nets. The few
//! modules that cannot be split so, such as one with interface ports, are held
//! as text: they have their ports, and can be instantiated.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::ops::Index;
use std::sync::Arc;

use verilox_const::Bit;
use verilox_diag::Diagnostic;
use verilox_elab::Direction;

use crate::Compiled;

mod buffer;
mod build;
mod edit;
mod flatten;
mod liberty;
mod logic;
mod write;

use liberty::Directions;
use logic::{Declared, Logic, Role};

pub use edit::EditError;
pub use liberty::LibertyError;

macro_rules! id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(u32);

        impl $name {
            fn new(index: usize) -> $name {
                $name(u32::try_from(index).unwrap_or(u32::MAX))
            }

            fn index(self) -> usize {
                self.0 as usize
            }
        }
    };
}

id! {
    /// A module of a [`Netlist`].
    ModuleId
}
id! {
    /// A net of a [`Module`].
    NetId
}
id! {
    /// An instance in a [`Module`].
    InstanceId
}

/// Things by number. One that is removed keeps its number, so that the others
/// keep theirs.
#[derive(Clone, Debug)]
struct Slots<T> {
    items: Vec<T>,
    live: Vec<bool>,
}

impl<T> Slots<T> {
    fn new(items: Vec<T>) -> Slots<T> {
        let live = vec![true; items.len()];
        Slots { items, live }
    }

    fn get(&self, at: usize) -> Option<&T> {
        self.items.get(at).filter(|_| self.live[at])
    }

    fn get_mut(&mut self, at: usize) -> Option<&mut T> {
        self.items.get_mut(at).filter(|_| self.live[at])
    }

    fn push(&mut self, item: T) -> usize {
        self.items.push(item);
        self.live.push(true);
        self.items.len() - 1
    }

    fn remove(&mut self, at: usize) {
        if let Some(live) = self.live.get_mut(at) {
            *live = false;
        }
    }

    fn iter(&self) -> impl Iterator<Item = (usize, &T)> {
        let live = self.items.iter().zip(&self.live).enumerate();
        live.filter(|(_, (_, live))| **live)
            .map(|(at, (item, _))| (at, item))
    }

    fn iter_mut(&mut self) -> impl Iterator<Item = &mut T> {
        let live = self.items.iter_mut().zip(&self.live);
        live.filter(|(_, live)| **live).map(|(item, _)| item)
    }
}

/// Why a design has no netlist.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum NetlistError {
    /// The design has errors, which [`Compiled::diagnostics`] lists.
    Errors,
}

impl fmt::Display for NetlistError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NetlistError::Errors => write!(f, "the design has errors"),
        }
    }
}

impl std::error::Error for NetlistError {}

/// What one bit of a pin or an assignment is connected to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum NetBit {
    /// A bit of a net, counted from its lowest one.
    Net(NetId, u32),
    /// A constant.
    Const(Bit),
    /// Nothing.
    Open,
}

/// An attribute: `(* keep = 1 *)`.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Attribute {
    /// Name.
    pub name: String,
    /// Value as Verilog text, `None` for an attribute without one.
    pub value: Option<String>,
}

/// A parameter that an instance of a cell sets.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Parameter {
    /// Name; `$1` is the first one given by position.
    pub name: String,
    /// Value as Verilog text.
    pub value: String,
}

/// A net of a module.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Net {
    /// Name, without the backslash of an escaped one.
    pub name: Arc<str>,
    /// Number of bits.
    pub width: u32,
    /// Declared range, `None` for a single bit declared without one. A net with
    /// several dimensions or another type has the range of all its bits.
    pub range: Option<(i64, i64)>,
    /// Whether the net is signed.
    pub signed: bool,
    /// Attributes of the declaration.
    pub attributes: Vec<Attribute>,
    declared: Option<Box<Declared>>,
}

/// A port of a module.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Port {
    /// Name.
    pub name: Arc<str>,
    /// Direction.
    pub direction: Direction,
    /// Number of bits; 0 for an interface port.
    pub width: u32,
    /// The net inside the module, `None` in a module held as text.
    pub net: Option<NetId>,
    /// Whether nets of any type can be connected to it.
    is_vector: bool,
}

/// A gate that is built into Verilog (LRM 28.4, 28.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[allow(missing_docs)] // each variant is named after its keyword
pub enum Gate {
    And,
    Nand,
    Or,
    Nor,
    Xor,
    Xnor,
    Buf,
    Not,
}

impl Gate {
    /// An output and an input.
    const MIN_PINS: usize = 2;
    const ALL: [Gate; 8] = [
        Gate::And,
        Gate::Nand,
        Gate::Or,
        Gate::Nor,
        Gate::Xor,
        Gate::Xnor,
        Gate::Buf,
        Gate::Not,
    ];

    /// The keyword.
    pub fn as_str(self) -> &'static str {
        match self {
            Gate::And => "and",
            Gate::Nand => "nand",
            Gate::Or => "or",
            Gate::Nor => "nor",
            Gate::Xor => "xor",
            Gate::Xnor => "xnor",
            Gate::Buf => "buf",
            Gate::Not => "not",
        }
    }

    fn named(name: &str) -> Option<Gate> {
        Gate::ALL.into_iter().find(|g| g.as_str() == name)
    }

    /// `buf` and `not` have one input, the last pin. The others have one
    /// output, the first.
    fn is_single_input(self) -> bool {
        matches!(self, Gate::Buf | Gate::Not)
    }

    fn is_inverted(self) -> bool {
        matches!(self, Gate::Nand | Gate::Nor | Gate::Xnor | Gate::Not)
    }

    fn direction(self, pin: usize, pins: usize) -> Direction {
        let output = match self.is_single_input() {
            true => pin + 1 < pins,
            false => pin == 0,
        };
        match output {
            true => Direction::Out,
            false => Direction::In,
        }
    }
}

/// What an instance is an instance of.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Cell {
    /// A module of the netlist.
    Module(ModuleId),
    /// A cell that the design does not define, by name.
    Undefined(Arc<str>),
    /// A gate that is built into Verilog. Its pins are named by their
    /// position from 0.
    Gate(Gate),
}

/// An instance in a module.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Instance {
    /// Name, without the backslash of an escaped one.
    pub name: Arc<str>,
    /// What it is an instance of.
    pub cell: Cell,
    /// Parameters, for a cell that the design does not define. Those of a
    /// module are part of the module.
    pub parameters: Vec<Parameter>,
    /// Attributes of the instantiation.
    pub attributes: Vec<Attribute>,
    range: Option<Box<(i64, i64)>>,
    pins: Vec<PinEnd>,
    /// Those of all pins, the lowest bit of a pin first.
    bits: Vec<NetBit>,
}

/// A pin, and where its bits end in those of its instance.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PinEnd {
    name: Arc<str>,
    direction: Option<Direction>,
    end: u32,
}

/// A pin of an instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Pin<'a> {
    /// Name of the port, or its position from 0 for a gate, and for a cell
    /// that the design does not define and that is connected by position.
    pub name: &'a str,
    /// Direction. That of a cell that the design does not define is known
    /// after [`Netlist::set_direction`] or [`Netlist::read_liberty`].
    pub direction: Option<Direction>,
    /// What each bit is connected to, the lowest first. Empty for an open pin
    /// of a cell that the design does not define.
    pub bits: &'a [NetBit],
}

impl Instance {
    /// The range of an array of cells that the design does not define. Its pins
    /// have the bits of all elements, or those that the elements share.
    pub fn range(&self) -> Option<(i64, i64)> {
        self.range.as_deref().copied()
    }

    /// The pins, in the order of the ports of a module.
    pub fn pins(&self) -> impl ExactSizeIterator<Item = Pin<'_>> {
        (0..self.pins.len()).map(|k| self.pin_at(k))
    }

    /// The pin named `name`.
    pub fn pin(&self, name: &str) -> Option<Pin<'_>> {
        let at = self.pins.iter().position(|p| *p.name == *name)?;
        Some(self.pin_at(at))
    }

    fn start(&self, pin: usize) -> usize {
        let before = pin.checked_sub(1).and_then(|k| self.pins.get(k));
        before.map_or(0, |p| p.end as usize)
    }

    fn pin_at(&self, k: usize) -> Pin<'_> {
        let pin = &self.pins[k];
        Pin {
            name: &pin.name,
            direction: pin.direction,
            bits: &self.bits[self.start(k)..pin.end as usize],
        }
    }
}

/// A continuous assignment between nets, the lowest bit of each side first.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Assign {
    /// Bits that are driven.
    pub target: Vec<NetBit>,
    /// What drives each of them.
    pub value: Vec<NetBit>,
}

/// A bit of a pin that is connected to a net.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Connection<'a> {
    /// The instance.
    pub instance: InstanceId,
    /// Name of the pin.
    pub pin: &'a str,
    /// Bit of the pin, counted from its lowest one.
    pub bit: u32,
    /// Bit of the net, counted from its lowest one.
    pub net_bit: u32,
}

/// Something that a bit of a net is connected to.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Terminal {
    /// A bit of a port of the module.
    Port {
        /// Name of the port.
        name: Arc<str>,
        /// Bit of the port, counted from its lowest one.
        bit: u32,
    },
    /// A bit of a pin of an instance.
    Pin {
        /// The instance.
        instance: InstanceId,
        /// Name of the pin.
        pin: Arc<str>,
        /// Bit of the pin, counted from its lowest one.
        bit: u32,
    },
    /// A bit that an assignment drives.
    AssignTarget {
        /// Index in [`Module::assigns`].
        index: usize,
        /// Bit of the target, counted from its lowest one.
        bit: u32,
    },
    /// A bit that an assignment reads.
    AssignValue {
        /// Index in [`Module::assigns`].
        index: usize,
        /// Bit of the value, counted from its lowest one.
        bit: u32,
    },
    /// Logic that uses the bit.
    Logic {
        /// Index in [`Module::logic`].
        index: usize,
        /// The net.
        net: NetId,
        /// Bit of the net, counted from its lowest one.
        bit: u32,
    },
}

/// What a bit of a net is connected to. An `inout` port or pin is a driver and
/// a load.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Terminals {
    /// What drives the bit.
    pub drivers: Vec<Terminal>,
    /// What reads the bit.
    pub loads: Vec<Terminal>,
    /// Pins whose direction is not known, see [`Netlist::set_direction`], and
    /// logic that can do both, such as a `tran`.
    pub unknown: Vec<Terminal>,
}

impl Terminals {
    fn add(&mut self, terminal: Terminal, drives: bool, reads: bool) {
        if drives {
            self.drivers.push(terminal.clone());
        }
        if reads {
            self.loads.push(terminal);
        }
    }
}

/// A bit of an instance, by its position in [`Instance::bits`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Use {
    instance: InstanceId,
    at: u32,
}

/// A module of a netlist. Index it with a [`NetId`] or an [`InstanceId`]. The
/// ID of something that was removed gives what it was.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Module {
    /// Name, without the backslash of an escaped one.
    pub name: Arc<str>,
    /// Attributes of the definition.
    pub attributes: Vec<Attribute>,
    ports: Vec<Port>,
    nets: Slots<Net>,
    instances: Slots<Instance>,
    assigns: Vec<Assign>,
    uses: Vec<Vec<Use>>,
    /// How many bits of ports and assignments are on each net.
    others: Vec<u32>,
    net_names: HashMap<Arc<str>, NetId>,
    instance_names: HashMap<Arc<str>, InstanceId>,
    logic: Logic,
    text: Option<Text>,
}

/// A module that is held as text.
#[derive(Clone, Debug)]
struct Text {
    verilog: String,
    /// What it instantiates.
    cells: Vec<Cell>,
    is_interface: bool,
}

impl Index<NetId> for Module {
    type Output = Net;

    fn index(&self, id: NetId) -> &Net {
        &self.nets.items[id.index()]
    }
}

impl Index<InstanceId> for Module {
    type Output = Instance;

    fn index(&self, id: InstanceId) -> &Instance {
        &self.instances.items[id.index()]
    }
}

impl Module {
    /// What the module instantiates.
    fn cells(&self) -> impl Iterator<Item = &Cell> {
        let cells = self.instances.iter().map(|(_, i)| &i.cell);
        cells.chain(self.cells_in_text())
    }

    fn cells_in_text(&self) -> impl Iterator<Item = &Cell> {
        let text = self.text.iter().flat_map(|t| &t.cells);
        text.chain(self.logic.items.iter().flat_map(|p| &p.cells))
    }

    /// The module of each instance of one.
    fn submodules(&self) -> impl Iterator<Item = ModuleId> + '_ {
        self.cells().filter_map(|c| match c {
            Cell::Module(id) => Some(*id),
            _ => None,
        })
    }

    /// Whether the module is held as text as a whole, because it has interface
    /// ports, for example. It has no nets, instances and assignments here.
    pub fn is_text(&self) -> bool {
        self.text.is_some()
    }

    /// What the module does besides connecting nets and instances: assignments
    /// that compute something, `always` blocks and other items, each as
    /// Verilog. An instance is among them when what it is connected to cannot
    /// be told by bits of nets, as for an interface.
    pub fn logic(&self) -> impl ExactSizeIterator<Item = String> + '_ {
        self.logic.items.iter().map(|p| {
            let text = self.text_of(&p.parts);
            let lines = text.trim_end().split('\n');
            let lines: Vec<&str> = lines.map(|l| l.strip_prefix("  ").unwrap_or(l)).collect();
            lines.join("\n")
        })
    }

    /// The ports in declaration order.
    pub fn ports(&self) -> &[Port] {
        &self.ports
    }

    /// The port named `name`.
    pub fn port(&self, name: &str) -> Option<&Port> {
        self.ports.iter().find(|p| *p.name == *name)
    }

    /// The nets, those of the ports among them, in declaration order.
    pub fn nets(&self) -> impl Iterator<Item = (NetId, &Net)> {
        self.nets.iter().map(|(k, n)| (NetId::new(k), n))
    }

    /// The net named `name`.
    pub fn net(&self, name: &str) -> Option<NetId> {
        self.net_names.get(name).copied()
    }

    /// The instances in elaboration order.
    pub fn instances(&self) -> impl Iterator<Item = (InstanceId, &Instance)> {
        self.instances.iter().map(|(k, i)| (InstanceId::new(k), i))
    }

    /// The instance named `name`.
    pub fn instance(&self, name: &str) -> Option<InstanceId> {
        self.instance_names.get(name).copied()
    }

    /// The bits of a net, the lowest first, to connect all of it.
    pub fn bits(&self, net: NetId) -> Vec<NetBit> {
        let width = self.nets.get(net.index()).map_or(0, |n| n.width);
        (0..width).map(|bit| NetBit::Net(net, bit)).collect()
    }

    /// The assignments between nets.
    pub fn assigns(&self) -> &[Assign] {
        &self.assigns
    }

    /// The bits of pins that are connected to a net, in no order. Ports and
    /// assignments are not among them.
    pub fn connections(&self, net: NetId) -> impl Iterator<Item = Connection<'_>> {
        self.pins_on(net).map(|(_, connection)| connection)
    }

    fn pins_on(&self, net: NetId) -> impl Iterator<Item = (&PinEnd, Connection<'_>)> {
        let uses = self.uses.get(net.index()).into_iter().flatten();
        uses.filter_map(|u| {
            let instance = self.instances.get(u.instance.index())?;
            let k = instance.pins.partition_point(|p| p.end <= u.at);
            let NetBit::Net(_, net_bit) = *instance.bits.get(u.at as usize)? else {
                return None;
            };
            let pin = instance.pins.get(k)?;
            let connection = Connection {
                instance: u.instance,
                pin: &pin.name,
                bit: u.at - instance.start(k) as u32,
                net_bit,
            };
            Some((pin, connection))
        })
    }

    /// The drivers and loads of a bit of a net, in no order.
    pub fn terminals(&self, net: NetId, bit: u32) -> Terminals {
        let mut found = Terminals::default();
        for (pin, c) in self.pins_on(net).filter(|(_, c)| c.net_bit == bit) {
            let terminal = Terminal::Pin {
                instance: c.instance,
                pin: pin.name.clone(),
                bit: c.bit,
            };
            match pin.direction {
                Some(d) => found.add(terminal, d != Direction::In, d != Direction::Out),
                None => found.unknown.push(terminal),
            }
        }
        if self.others.get(net.index()).is_some_and(|&count| count > 0) {
            self.add_others(net, bit, &mut found);
        }
        for &item in self.logic.on(net) {
            let index = item as usize;
            let uses = self
                .logic
                .items
                .get(index)
                .into_iter()
                .flat_map(|p| &p.uses);
            let uses = uses.filter(|a| a.net == net && (a.low..a.end).contains(&bit));
            let (mut drives, mut reads, mut unknown) = (false, false, false);
            for a in uses {
                match a.role {
                    Role::Drives => drives = true,
                    Role::Reads => reads = true,
                    Role::Unknown => unknown = true,
                }
            }
            let terminal = Terminal::Logic { index, net, bit };
            match unknown {
                true => found.unknown.push(terminal),
                false => found.add(terminal, drives, reads),
            }
        }
        found
    }

    /// The ports and assignments on a bit.
    fn add_others(&self, net: NetId, bit: u32, found: &mut Terminals) {
        let ports = self.ports.iter().filter(|p| p.net == Some(net));
        for p in ports.filter(|p| bit < p.width) {
            let name = p.name.clone();
            let (drives, reads) = (p.direction != Direction::Out, p.direction != Direction::In);
            found.add(Terminal::Port { name, bit }, drives, reads);
        }
        let this = NetBit::Net(net, bit);
        for (index, a) in self.assigns.iter().enumerate() {
            for (bit, _) in (0..).zip(&a.target).filter(|(_, b)| **b == this) {
                found.add(Terminal::AssignTarget { index, bit }, true, false);
            }
            for (bit, _) in (0..).zip(&a.value).filter(|(_, b)| **b == this) {
                found.add(Terminal::AssignValue { index, bit }, false, true);
            }
        }
    }
}

/// The modules of a design, each held once for all its instances. Index it
/// with a [`ModuleId`].
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Netlist {
    modules: Slots<Module>,
    names: HashMap<Arc<str>, ModuleId>,
    /// Declarations outside the modules.
    shared: String,
    /// What text of a module names by a path into another one.
    paths: HashSet<String>,
    /// Those of pins, by the name of a cell that is not defined.
    directions: Directions,
    /// `E-EMIT-UNSUPPORTED` for each construct that the text of a module does
    /// not keep.
    pub diagnostics: Vec<Diagnostic>,
}

impl Index<ModuleId> for Netlist {
    type Output = Module;

    fn index(&self, id: ModuleId) -> &Module {
        &self.modules.items[id.index()]
    }
}

impl Netlist {
    /// The modules. Those of a design are in an order from the top down.
    pub fn modules(&self) -> impl Iterator<Item = (ModuleId, &Module)> {
        self.modules.iter().map(|(k, m)| (ModuleId::new(k), m))
    }

    /// The module named `name`. A module used with several sets of parameters
    /// is one module for each, named as in
    /// [`emit_elaborated`](crate::codegen::emit_elaborated).
    pub fn module(&self, name: &str) -> Option<ModuleId> {
        self.names.get(name).copied()
    }

    /// The modules that no other one instantiates.
    pub fn tops(&self) -> Vec<ModuleId> {
        let used = self.modules().flat_map(|(_, m)| m.submodules());
        let used: HashSet<ModuleId> = used.collect();
        let ids = self.modules().map(|(id, _)| id);
        ids.filter(|id| !used.contains(id)).collect()
    }

    /// The netlist as Verilog.
    pub fn verilog(&self) -> String {
        write::verilog(self)
    }
}

impl Compiled {
    /// The design as a [`Netlist`]. It is a copy: changes to it do not reach
    /// the design.
    pub fn netlist(&self) -> Result<Netlist, NetlistError> {
        match self.has_errors() {
            true => Err(NetlistError::Errors),
            false => Ok(build::netlist(&self.design, &self.library())),
        }
    }
}
