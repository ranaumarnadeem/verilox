// SPDX-License-Identifier: Apache-2.0
//! Edits of a netlist. Each checks everything before it changes anything.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

use verilox_elab::Direction;
use verilox_span::SourceDb;
use verilox_syntax::{parse, preprocess, Options, ParseOptions};

use super::build::gate;
use super::liberty::Directions;
use super::logic::Logic;
use super::{
    Assign, Cell, Gate, Instance, InstanceId, Module, ModuleId, Net, NetBit, NetId, Netlist,
    Parameter, PinEnd, Port, Slots, Use,
};

/// Why an edit was refused. The netlist is as it was before.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum EditError {
    /// There is no such module, net, instance or assignment, or it was
    /// removed.
    Missing,
    /// The module is held as text.
    Text(String),
    /// Text of a module names this by its path, or connects this port.
    NamedInText(String),
    /// Not a name: empty, or with a blank or a character outside of ASCII.
    InvalidName(String),
    /// The name is in use.
    Taken(String),
    /// Something is still connected to it, or an instance of it.
    InUse(String),
    /// The cell has no such port, or none that a net can be connected to.
    NoPort(String),
    /// A pin, an assignment or a net has another width.
    #[non_exhaustive]
    Width {
        /// The width it has.
        expected: usize,
        /// The width that was given.
        found: usize,
    },
    /// Something that is driven was given a constant or left open.
    NotNet,
    /// The module would contain itself.
    Recursive(String),
    /// Only cells that the design does not define have parameters.
    Parameters(String),
    /// Not the text of a value.
    InvalidValue(String),
    /// The netlist defines the cell, and so the directions of its pins.
    Defined(String),
    /// Something is not on the same bit of a net as the others.
    OtherNet(String),
    /// Something drives the net where only loads can be.
    Driver(String),
    /// It is no instance of a module of the netlist.
    Undefined(String),
    /// There would be more instances than a design can have.
    TooLarge(String),
    /// It is an array of instances.
    Array(String),
    /// Logic keeps it in its place: it names something by a path, or a part of
    /// a net.
    Logic(String),
}

impl fmt::Display for EditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EditError::Missing => write!(f, "it is not in the netlist"),
            EditError::Text(n) => write!(f, "module '{n}' is held as text"),
            EditError::NamedInText(n) => write!(f, "the text of a module names '{n}'"),
            EditError::InvalidName(n) => write!(f, "'{n}' is not a valid name"),
            EditError::Taken(n) => write!(f, "'{n}' is already in use"),
            EditError::InUse(n) => write!(f, "'{n}' is still connected or instantiated"),
            EditError::NoPort(n) => write!(f, "the cell has no port '{n}' for nets"),
            EditError::Width { expected, found } => {
                write!(f, "{found} bits given for {expected}")
            }
            EditError::NotNet => write!(f, "only a net can be driven"),
            EditError::Recursive(n) => write!(f, "module '{n}' would contain itself"),
            EditError::Parameters(n) => write!(f, "'{n}' has no parameters to set"),
            EditError::InvalidValue(v) => write!(f, "'{v}' is not a value"),
            EditError::Defined(n) => write!(f, "the netlist defines '{n}'"),
            EditError::OtherNet(n) => write!(f, "'{n}' is not on the same net"),
            EditError::Driver(n) => write!(f, "'{n}' drives the net"),
            EditError::Undefined(n) => write!(f, "'{n}' is not an instance of a module"),
            EditError::TooLarge(n) => write!(f, "module '{n}' has too many instances"),
            EditError::Array(n) => write!(f, "'{n}' is an array of instances"),
            EditError::Logic(n) => write!(f, "logic keeps '{n}' where it is"),
        }
    }
}

impl std::error::Error for EditError {}

/// LRM 5.6.1: an escaped name has any printable character of ASCII.
pub(super) fn check_name(name: &str) -> Result<(), EditError> {
    match !name.is_empty() && name.bytes().all(|b| b.is_ascii_graphic()) {
        true => Ok(()),
        false => Err(EditError::InvalidName(name.to_string())),
    }
}

/// Whether `value` can stand between the parentheses of a parameter.
fn is_value(value: &str) -> bool {
    let hidden = value.contains(['`', '\n']) || value.contains("//") || value.contains("/*");
    if hidden || value.trim().is_empty() {
        return false;
    }
    if value.len() < 10 && value.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    let mut db = SourceDb::new();
    let text = format!("module m;\ncell_x #(.p(\n{value}\n)) u ();\nendmodule\n");
    let file = db.add("value", text);
    let pp = preprocess(&mut db, file, &Options::default());
    let tree = parse(&db, &pp, &ParseOptions::default());
    let one = tree
        .syntax()
        .descendants()
        .filter(|n| n.kind() == verilox_syntax::SyntaxKind::NamedArg)
        .count();
    one == 1 && pp.diagnostics.is_empty() && tree.diagnostics.is_empty()
}

impl Module {
    pub(super) fn new(name: impl Into<Arc<str>>) -> Module {
        Module {
            name: name.into(),
            attributes: Vec::new(),
            ports: Vec::new(),
            nets: Slots::new(Vec::new()),
            instances: Slots::new(Vec::new()),
            assigns: Vec::new(),
            uses: Vec::new(),
            others: Vec::new(),
            net_names: HashMap::new(),
            instance_names: HashMap::new(),
            logic: Logic::default(),
            text: None,
        }
    }

    /// Whether a net or an instance has the name, or logic uses it.
    pub(super) fn is_taken(&self, name: &str) -> bool {
        self.net_names.contains_key(name)
            || self.instance_names.contains_key(name)
            || self.logic.is_taken(name)
    }

    /// Whether `name` can be given to a net or an instance.
    fn check_free(&self, name: &str) -> Result<(), EditError> {
        check_name(name)?;
        match self.is_taken(name) {
            true => Err(EditError::Taken(name.to_string())),
            false => Ok(()),
        }
    }

    /// `name`, or with a number after it when that is in use.
    pub(super) fn free_name(&self, name: &str) -> String {
        let mut free = name.to_string();
        let mut count = 0;
        while self.is_taken(&free) {
            count += 1;
            free = format!("{name}_{count}");
        }
        free
    }

    fn check_bits(&self, bits: &[NetBit]) -> Result<(), EditError> {
        let known = |b: &NetBit| match b {
            NetBit::Net(net, bit) => {
                let net = self.nets.get(net.index());
                net.is_some_and(|n| *bit < n.width)
            }
            _ => true,
        };
        match bits.iter().all(known) {
            true => Ok(()),
            false => Err(EditError::Missing),
        }
    }

    pub(super) fn push_net(&mut self, net: Net) -> NetId {
        let name = net.name.clone();
        let id = NetId::new(self.nets.push(net));
        self.uses.push(Vec::new());
        self.others.push(0);
        self.net_names.insert(name, id);
        id
    }

    pub(super) fn push_port(&mut self, port: Port) {
        if let Some(net) = port.net {
            self.count_others(&self.bits(net), true);
        }
        self.ports.push(port);
    }

    pub(super) fn push_instance(&mut self, instance: Instance) -> InstanceId {
        let id = InstanceId::new(self.instances.items.len());
        for (at, &bit) in (0..).zip(&instance.bits) {
            self.add_use(bit, id, at);
        }
        self.instance_names.insert(instance.name.clone(), id);
        self.instances.push(instance);
        id
    }

    pub(super) fn push_assign(&mut self, target: Vec<NetBit>, value: Vec<NetBit>) {
        self.count_others(&target, true);
        self.count_others(&value, true);
        self.assigns.push(Assign { target, value });
    }

    /// Removes an instance with its connections.
    pub(super) fn drop_instance(&mut self, id: InstanceId, name: &str) {
        self.set_pins(id, Vec::new(), Vec::new());
        self.instances.remove(id.index());
        self.instance_names.remove(name);
    }

    /// Counts bits of a port or an assignment, or no longer.
    pub(super) fn count_others(&mut self, bits: &[NetBit], added: bool) {
        for bit in bits {
            if let NetBit::Net(net, _) = bit {
                if let Some(count) = self.others.get_mut(net.index()) {
                    *count = match added {
                        true => *count + 1,
                        false => count.saturating_sub(1),
                    };
                }
            }
        }
    }

    fn add_use(&mut self, bit: NetBit, instance: InstanceId, at: u32) {
        if let NetBit::Net(net, _) = bit {
            if let Some(uses) = self.uses.get_mut(net.index()) {
                uses.push(Use { instance, at });
            }
        }
    }

    fn remove_use(&mut self, bit: NetBit, instance: InstanceId, at: u32) {
        if let NetBit::Net(net, _) = bit {
            if let Some(uses) = self.uses.get_mut(net.index()) {
                if let Some(k) = uses.iter().rposition(|u| *u == Use { instance, at }) {
                    uses.swap_remove(k);
                }
            }
        }
    }

    /// Puts other pins on an instance.
    pub(super) fn set_pins(&mut self, id: InstanceId, pins: Vec<PinEnd>, bits: Vec<NetBit>) {
        let Some(instance) = self.instances.get_mut(id.index()) else {
            return;
        };
        let old = std::mem::replace(&mut instance.bits, bits.clone());
        instance.pins = pins;
        for at in 0..old.len().max(bits.len()) {
            let (before, after) = (old.get(at), bits.get(at));
            if before != after {
                if let Some(&b) = before {
                    self.remove_use(b, id, at as u32);
                }
                if let Some(&b) = after {
                    self.add_use(b, id, at as u32);
                }
            }
        }
    }

    /// Connects the bits of an instance from `start` on.
    fn set_bits(&mut self, id: InstanceId, start: usize, bits: &[NetBit]) {
        for (at, &new) in (start..).zip(bits) {
            let instance = self.instances.get_mut(id.index());
            let Some(bit) = instance.and_then(|i| i.bits.get_mut(at)) else {
                return;
            };
            let old = std::mem::replace(bit, new);
            if old != new {
                self.remove_use(old, id, at as u32);
                self.add_use(new, id, at as u32);
            }
        }
    }

    fn port_index(&self, name: &str) -> Option<usize> {
        self.ports.iter().position(|p| *p.name == *name)
    }
}

/// A pin with its name, direction and bits.
type OwnPin = (Arc<str>, Option<Direction>, Vec<NetBit>);

impl Instance {
    fn own_pins(&self) -> impl Iterator<Item = OwnPin> + '_ {
        let names = self.pins.iter().map(|p| p.name.clone());
        let pins = names.zip(self.pins());
        pins.map(|(name, p)| (name, p.direction, p.bits.to_vec()))
    }
}

/// The pins and bits of an instance, one pin after the other.
fn collected(pins: Vec<OwnPin>) -> (Vec<PinEnd>, Vec<NetBit>) {
    let mut all = Vec::new();
    let mut ends = Vec::new();
    for (name, direction, bits) in pins {
        all.extend(bits);
        ends.push(PinEnd {
            name,
            direction,
            end: all.len() as u32,
        });
    }
    (ends, all)
}

/// Whether `bits` can be connected to a pin of `direction`.
fn check_driven(direction: Option<Direction>, bits: &[NetBit]) -> Result<(), EditError> {
    let constant = bits.iter().any(|b| matches!(b, NetBit::Const(_)));
    match direction == Some(Direction::Out) && constant {
        true => Err(EditError::NotNet),
        false => Ok(()),
    }
}

impl Default for Netlist {
    fn default() -> Netlist {
        Netlist::new()
    }
}

impl Netlist {
    /// A netlist without modules.
    pub fn new() -> Netlist {
        Netlist {
            modules: Slots::new(Vec::new()),
            names: HashMap::new(),
            shared: String::new(),
            paths: HashSet::new(),
            directions: HashMap::new(),
            diagnostics: Vec::new(),
        }
    }

    pub(super) fn structure(&self, module: ModuleId) -> Result<&Module, EditError> {
        let m = self.modules.get(module.index());
        let m = m.ok_or(EditError::Missing)?;
        match m.is_text() {
            true => Err(EditError::Text(m.name.to_string())),
            false => Ok(m),
        }
    }

    pub(super) fn structure_mut(&mut self, module: ModuleId) -> Result<&mut Module, EditError> {
        self.structure(module)?;
        let m = self.modules.get_mut(module.index());
        m.ok_or(EditError::Missing)
    }

    /// Whether the text of a module can name something called `name`.
    pub(super) fn check_unnamed(&self, name: &str) -> Result<(), EditError> {
        let parts = name.split(['.', '[', ']']).chain([name]);
        match parts.into_iter().any(|p| self.paths.contains(p)) {
            true => Err(EditError::NamedInText(name.to_string())),
            false => Ok(()),
        }
    }

    /// Whether `name` can be given to a module.
    fn check_module_name(&self, name: &str) -> Result<(), EditError> {
        check_name(name)?;
        let undefined = |c: &Cell| matches!(c, Cell::Undefined(n) if **n == *name);
        let taken = self.names.contains_key(name)
            || Gate::named(name).is_some()
            || self.modules().any(|(_, m)| m.cells().any(undefined));
        match taken {
            true => Err(EditError::Taken(name.to_string())),
            false => Ok(()),
        }
    }

    fn is_in_text(&self, module: ModuleId) -> bool {
        let mut cells = self.modules().flat_map(|(_, m)| m.cells_in_text());
        cells.any(|c| *c == Cell::Module(module))
    }

    /// What `name` is an instance of, when `module` has one.
    fn cell(&self, module: ModuleId, name: &str) -> Result<Cell, EditError> {
        check_name(name)?;
        if let Some(gate) = Gate::named(name) {
            return Ok(Cell::Gate(gate));
        }
        let Some(id) = self.module(name) else {
            return Ok(Cell::Undefined(name.into()));
        };
        if self.below(id).contains(&module) {
            return Err(EditError::Recursive(name.to_string()));
        }
        let text = self[id].text.as_ref();
        if let Some(port) = self[id].ports.iter().find(|p| !p.is_vector) {
            return Err(EditError::NoPort(port.name.to_string()));
        }
        match text.is_some_and(|t| t.is_interface) {
            true => Err(EditError::Text(name.to_string())),
            false => Ok(Cell::Module(id)),
        }
    }

    /// Adds an empty module.
    pub fn add_module(&mut self, name: &str) -> Result<ModuleId, EditError> {
        self.check_module_name(name)?;
        let id = ModuleId::new(self.modules.push(Module::new(name)));
        self.names.insert(self[id].name.clone(), id);
        Ok(id)
    }

    /// Removes a module that has no instance.
    pub fn remove_module(&mut self, module: ModuleId) -> Result<(), EditError> {
        let m = self.modules.get(module.index()).ok_or(EditError::Missing)?;
        let name = m.name.clone();
        let is_cell = |c: &Cell| *c == Cell::Module(module);
        if self.modules().any(|(_, m)| m.cells().any(is_cell)) {
            return Err(EditError::InUse(name.to_string()));
        }
        self.check_unnamed(&name)?;
        self.modules.remove(module.index());
        self.names.remove(&name);
        Ok(())
    }

    /// Gives a module another name, in its instances too.
    pub fn rename_module(&mut self, module: ModuleId, name: &str) -> Result<(), EditError> {
        let old = self.structure(module)?.name.clone();
        if *old == *name {
            return Ok(());
        }
        self.check_module_name(name)?;
        self.check_unnamed(&old)?;
        if self.is_in_text(module) {
            return Err(EditError::NamedInText(old.to_string()));
        }
        let name: Arc<str> = name.into();
        self.structure_mut(module)?.name = name.clone();
        self.names.remove(&old);
        self.names.insert(name, module);
        Ok(())
    }

    /// Adds a net of `width` bits, declared as `[width-1:0]`.
    pub fn add_net(
        &mut self,
        module: ModuleId,
        name: &str,
        width: u32,
    ) -> Result<NetId, EditError> {
        let m = self.structure_mut(module)?;
        m.check_free(name)?;
        if width == 0 || width > verilox_const::MAX_WIDTH {
            return Err(EditError::Width {
                expected: 1,
                found: width as usize,
            });
        }
        Ok(m.push_net(Net {
            name: name.into(),
            width,
            range: (width > 1).then(|| (i64::from(width) - 1, 0)),
            signed: false,
            attributes: Vec::new(),
            declared: None,
        }))
    }

    /// Removes a net that nothing is connected to and that is no port.
    pub fn remove_net(&mut self, module: ModuleId, net: NetId) -> Result<(), EditError> {
        let m = self.structure(module)?;
        let name = m.nets.get(net.index()).ok_or(EditError::Missing)?;
        let name = name.name.clone();
        self.check_unnamed(&name)?;
        let used = m.uses.get(net.index()).is_some_and(|u| !u.is_empty())
            || m.others.get(net.index()).is_some_and(|&count| count > 0)
            || m.logic.uses(net);
        if used {
            return Err(EditError::InUse(name.to_string()));
        }
        let m = self.structure_mut(module)?;
        m.nets.remove(net.index());
        m.net_names.remove(&name);
        Ok(())
    }

    /// Gives a net another name. The net of a port gets it from
    /// [`rename_port`](Netlist::rename_port).
    pub fn rename_net(
        &mut self,
        module: ModuleId,
        net: NetId,
        name: &str,
    ) -> Result<(), EditError> {
        let m = self.structure(module)?;
        let old = m.nets.get(net.index()).ok_or(EditError::Missing)?;
        let old = old.name.clone();
        if *old == *name {
            return Ok(());
        }
        m.check_free(name)?;
        self.check_unnamed(&old)?;
        if m.ports.iter().any(|p| p.net == Some(net)) {
            return Err(EditError::InUse(old.to_string()));
        }
        self.name_net(module, net, name)
    }

    fn name_net(&mut self, module: ModuleId, net: NetId, name: &str) -> Result<(), EditError> {
        let m = self.structure_mut(module)?;
        let name: Arc<str> = name.into();
        let found = m.nets.get_mut(net.index()).ok_or(EditError::Missing)?;
        let old = std::mem::replace(&mut found.name, name.clone());
        m.net_names.remove(&old);
        m.net_names.insert(name, net);
        Ok(())
    }

    /// Adds a port after the others. It is the net of that name, which is
    /// added when there is none. The instances of the module leave it open.
    pub fn add_port(
        &mut self,
        module: ModuleId,
        name: &str,
        direction: Direction,
        width: u32,
    ) -> Result<NetId, EditError> {
        let m = self.structure(module)?;
        if !matches!(direction, Direction::In | Direction::Out | Direction::InOut) {
            return Err(EditError::NoPort(name.to_string()));
        }
        if m.port(name).is_some() {
            return Err(EditError::Taken(name.to_string()));
        }
        let net = match m.net(name) {
            Some(net) if m[net].width == width => net,
            Some(net) => {
                return Err(EditError::Width {
                    expected: m[net].width as usize,
                    found: width as usize,
                })
            }
            None => self.add_net(module, name, width)?,
        };
        let name: Arc<str> = name.into();
        self.structure_mut(module)?.push_port(Port {
            name: name.clone(),
            direction,
            width,
            net: Some(net),
            is_vector: true,
        });
        for i in self.instances_mut(module) {
            i.bits
                .extend(std::iter::repeat_n(NetBit::Open, width as usize));
            i.pins.push(PinEnd {
                name: name.clone(),
                direction: Some(direction),
                end: i.bits.len() as u32,
            });
        }
        Ok(net)
    }

    /// The instances of a module.
    fn instances_mut(&mut self, of: ModuleId) -> impl Iterator<Item = &mut Instance> {
        let instances = self.modules.iter_mut().flat_map(|m| m.instances.iter_mut());
        instances.filter(move |i| i.cell == Cell::Module(of))
    }

    /// Whether the port of a module can change: no text connects it.
    fn check_port(&self, module: ModuleId, port: &str) -> Result<(), EditError> {
        self.check_unnamed(port)?;
        match self.is_in_text(module) {
            true => Err(EditError::NamedInText(port.to_string())),
            false => Ok(()),
        }
    }

    /// Makes a port a plain net. The instances of the module lose the pin.
    pub fn remove_port(&mut self, module: ModuleId, port: &str) -> Result<(), EditError> {
        let m = self.structure(module)?;
        let at = m.port_index(port);
        let at = at.ok_or_else(|| EditError::NoPort(port.to_string()))?;
        self.check_port(module, port)?;
        let m = self.structure_mut(module)?;
        if let Some(net) = m.ports.remove(at).net {
            m.count_others(&m.bits(net), false);
        }
        for m in self.modules.iter_mut() {
            let of = |i: &Instance| i.cell == Cell::Module(module);
            let ids = m.instances().filter(|(_, i)| of(i)).map(|(id, _)| id);
            for id in ids.collect::<Vec<_>>() {
                let pins = m[id].own_pins().filter(|(name, ..)| **name != *port);
                let (pins, bits) = collected(pins.collect());
                m.set_pins(id, pins, bits);
            }
        }
        Ok(())
    }

    /// Gives a port and its net another name, in the instances of the module
    /// too.
    pub fn rename_port(
        &mut self,
        module: ModuleId,
        port: &str,
        name: &str,
    ) -> Result<(), EditError> {
        let m = self.structure(module)?;
        let at = m.port_index(port);
        let at = at.ok_or_else(|| EditError::NoPort(port.to_string()))?;
        if port == name {
            return Ok(());
        }
        let net = m.ports[at].net.ok_or(EditError::Missing)?;
        m.check_free(name)?;
        self.check_port(module, port)?;
        self.name_net(module, net, name)?;
        let name: Arc<str> = name.into();
        self.structure_mut(module)?.ports[at].name = name.clone();
        for i in self.instances_mut(module) {
            for p in i.pins.iter_mut().filter(|p| *p.name == *port) {
                p.name = name.clone();
            }
        }
        Ok(())
    }

    /// Adds an instance of `cell`: a module of the netlist, a gate such as
    /// `nand`, or else a cell that the netlist does not define. The pins of a
    /// module are open. A gate starts with an output and an input, and a cell
    /// that is not defined has the pins that are connected.
    pub fn add_instance(
        &mut self,
        module: ModuleId,
        cell: &str,
        name: &str,
    ) -> Result<InstanceId, EditError> {
        self.structure(module)?.check_free(name)?;
        let cell = self.cell(module, cell)?;
        let name: Arc<str> = name.into();
        let (pins, bits) = match &cell {
            Cell::Module(id) => self.open_pins(*id),
            _ => (Vec::new(), Vec::new()),
        };
        let instance = match cell {
            Cell::Gate(kind) => gate(kind, name, vec![NetBit::Open; Gate::MIN_PINS]),
            cell => Instance {
                name,
                range: None,
                cell,
                parameters: Vec::new(),
                attributes: Vec::new(),
                pins,
                bits,
            },
        };
        Ok(self.structure_mut(module)?.push_instance(instance))
    }

    fn open_pins(&self, module: ModuleId) -> (Vec<PinEnd>, Vec<NetBit>) {
        let open = |p: &Port| {
            let bits = vec![NetBit::Open; p.width as usize];
            (p.name.clone(), Some(p.direction), bits)
        };
        collected(self[module].ports.iter().map(open).collect())
    }

    /// Removes an instance with its connections.
    pub fn remove_instance(
        &mut self,
        module: ModuleId,
        instance: InstanceId,
    ) -> Result<(), EditError> {
        let name = self.instance_name(module, instance)?;
        self.check_unnamed(&name)?;
        self.structure_mut(module)?.drop_instance(instance, &name);
        Ok(())
    }

    pub(super) fn instance_name(
        &self,
        module: ModuleId,
        id: InstanceId,
    ) -> Result<Arc<str>, EditError> {
        let instance = self.structure(module)?.instances.get(id.index());
        Ok(instance.ok_or(EditError::Missing)?.name.clone())
    }

    /// Gives an instance another name.
    pub fn rename_instance(
        &mut self,
        module: ModuleId,
        instance: InstanceId,
        name: &str,
    ) -> Result<(), EditError> {
        let old = self.instance_name(module, instance)?;
        if *old == *name {
            return Ok(());
        }
        self.structure(module)?.check_free(name)?;
        self.check_unnamed(&old)?;
        let name: Arc<str> = name.into();
        let m = self.structure_mut(module)?;
        if let Some(i) = m.instances.get_mut(instance.index()) {
            i.name = name.clone();
        }
        m.instance_names.remove(&old);
        m.instance_names.insert(name, instance);
        Ok(())
    }

    /// Makes an instance one of another cell, named as in
    /// [`add_instance`](Netlist::add_instance). The connections stay, so the
    /// new cell needs a port of the same name and width for each pin that is
    /// connected.
    pub fn set_cell(
        &mut self,
        module: ModuleId,
        instance: InstanceId,
        cell: &str,
    ) -> Result<(), EditError> {
        self.instance_name(module, instance)?;
        let cell = self.cell(module, cell)?;
        let old = &self.structure(module)?[instance];
        if !matches!(cell, Cell::Undefined(_)) && !old.parameters.is_empty() {
            return Err(EditError::Parameters(old.name.to_string()));
        }
        // The elements of a known cell split its pins by the width of its ports.
        if !matches!(cell, Cell::Undefined(_)) && old.range.is_some() {
            return Err(EditError::Array(old.name.to_string()));
        }
        let is_connected = |p: &super::Pin| p.bits.iter().any(|b| *b != NetBit::Open);
        let (pins, bits) = match &cell {
            Cell::Undefined(cell) => {
                let pin = |(name, _, mut bits): OwnPin| {
                    if bits.iter().all(|b| *b == NetBit::Open) {
                        bits.clear();
                    }
                    let direction = self.direction(cell, &name);
                    check_driven(direction, &bits)?;
                    Ok((name, direction, bits))
                };
                collected(old.own_pins().map(pin).collect::<Result<_, EditError>>()?)
            }
            Cell::Module(id) => {
                let ports = &self[*id].ports;
                for pin in old.pins().filter(is_connected) {
                    let port = ports.iter().find(|p| *p.name == *pin.name);
                    let port = port.ok_or_else(|| EditError::NoPort(pin.name.to_string()))?;
                    if port.width as usize != pin.bits.len() {
                        return Err(EditError::Width {
                            expected: port.width as usize,
                            found: pin.bits.len(),
                        });
                    }
                    check_driven(Some(port.direction), pin.bits)?;
                }
                let pin = |p: &Port| {
                    let bits = old.pin(&p.name).filter(is_connected);
                    let bits = bits.map(|o| o.bits.to_vec());
                    let open = || vec![NetBit::Open; p.width as usize];
                    (p.name.clone(), Some(p.direction), bits.unwrap_or_else(open))
                };
                collected(ports.iter().map(pin).collect())
            }
            Cell::Gate(kind) => {
                let most = old.pins.len().max(Gate::MIN_PINS);
                let number = |name: &str| (0..most).find(|k| name == k.to_string());
                let last = old.pins().filter_map(|p| number(p.name)).max();
                let count = last.map_or(0, |k| k + 1).max(Gate::MIN_PINS);
                let mut bits = vec![NetBit::Open; count];
                for pin in old.pins() {
                    let fits = |&k: &usize| {
                        let direction = kind.direction(k, count);
                        pin.direction.is_none_or(|d| d == direction)
                    };
                    let k = match number(pin.name).filter(fits) {
                        Some(k) => k,
                        None if !is_connected(&pin) => continue,
                        None => return Err(EditError::NoPort(pin.name.to_string())),
                    };
                    match pin.bits {
                        [] => {}
                        [bit] => bits[k] = *bit,
                        more => {
                            return Err(EditError::Width {
                                expected: 1,
                                found: more.len(),
                            })
                        }
                    }
                    check_driven(Some(kind.direction(k, count)), pin.bits)?;
                }
                let gate = gate(*kind, old.name.clone(), bits);
                (gate.pins, gate.bits)
            }
        };
        let m = self.structure_mut(module)?;
        m.set_pins(instance, pins, bits);
        if let Some(i) = m.instances.get_mut(instance.index()) {
            i.cell = cell;
        }
        Ok(())
    }

    /// Connects a pin to `bits`, the lowest first, instead of what it was
    /// connected to. A cell that the netlist does not define gets the pin when
    /// it has none of that name. A gate gets one more pin when `pin` is the
    /// number after its last.
    pub fn connect(
        &mut self,
        module: ModuleId,
        instance: InstanceId,
        pin: &str,
        bits: &[NetBit],
    ) -> Result<(), EditError> {
        self.instance_name(module, instance)?;
        let m = self.structure(module)?;
        let i = &m[instance];
        m.check_bits(bits)?;
        check_name(pin)?;
        let at = i.pins.iter().position(|p| *p.name == *pin);
        let missing = || EditError::NoPort(pin.to_string());
        let expected = match (&i.cell, at) {
            (Cell::Undefined(_), _) => bits.len(),
            (Cell::Module(_), Some(at)) => i.pin_at(at).bits.len(),
            (Cell::Gate(_), Some(_)) => 1,
            (Cell::Gate(_), None) if pin == i.pins.len().to_string() => 1,
            _ => return Err(missing()),
        };
        if expected != bits.len() {
            return Err(EditError::Width {
                expected,
                found: bits.len(),
            });
        }
        if let Cell::Module(cell) = i.cell {
            let takes_nets = self[cell].port(pin).is_none_or(|p| p.is_vector);
            if !takes_nets && bits.iter().any(|b| *b != NetBit::Open) {
                return Err(missing());
            }
        }
        if let Some(at) = at.filter(|&at| i.pin_at(at).bits.len() == bits.len()) {
            check_driven(i.pins[at].direction, bits)?;
            let start = i.start(at);
            self.structure_mut(module)?.set_bits(instance, start, bits);
            return Ok(());
        }
        let mut pins: Vec<OwnPin> = i.own_pins().collect();
        match at {
            Some(at) => pins[at].2 = bits.to_vec(),
            None => {
                let direction = match &i.cell {
                    Cell::Undefined(cell) => self.direction(cell, pin),
                    _ => None,
                };
                pins.push((pin.into(), direction, bits.to_vec()));
            }
        }
        if let Cell::Gate(kind) = i.cell {
            let count = pins.len();
            for (k, p) in pins.iter_mut().enumerate() {
                p.1 = Some(kind.direction(k, count));
            }
        }
        pins.iter().try_for_each(|p| check_driven(p.1, &p.2))?;
        let (pins, bits) = collected(pins);
        self.structure_mut(module)?.set_pins(instance, pins, bits);
        Ok(())
    }

    /// Leaves a pin open.
    pub fn disconnect(
        &mut self,
        module: ModuleId,
        instance: InstanceId,
        pin: &str,
    ) -> Result<(), EditError> {
        self.instance_name(module, instance)?;
        let i = &self.structure(module)?[instance];
        let old = i.pin(pin);
        let old = old.ok_or_else(|| EditError::NoPort(pin.to_string()))?;
        let open = match i.cell {
            Cell::Undefined(_) => Vec::new(),
            _ => vec![NetBit::Open; old.bits.len()],
        };
        self.connect(module, instance, pin, &open)
    }

    pub(super) fn direction(&self, cell: &str, pin: &str) -> Option<Direction> {
        self.directions.get(cell)?.get(pin).copied()
    }

    /// Tells the direction of a pin of a cell that the netlist does not
    /// define, for the instances there are and those added later.
    pub fn set_direction(
        &mut self,
        cell: &str,
        pin: &str,
        direction: Direction,
    ) -> Result<(), EditError> {
        check_name(cell)?;
        check_name(pin)?;
        if self.names.contains_key(cell) || Gate::named(cell).is_some() {
            return Err(EditError::Defined(cell.to_string()));
        }
        if !matches!(direction, Direction::In | Direction::Out | Direction::InOut) {
            return Err(EditError::NoPort(pin.to_string()));
        }
        let pins = HashMap::from([(pin.into(), direction)]);
        let cells = Directions::from([(cell.into(), pins)]);
        self.add_directions(cells).map_err(|(.., error)| error)
    }

    /// Tells the directions of pins of cells that the netlist does not define,
    /// or gives the first pin that is connected in another way.
    pub(super) fn add_directions(
        &mut self,
        cells: Directions,
    ) -> Result<(), (Arc<str>, Arc<str>, EditError)> {
        let of = |i: &Instance| match &i.cell {
            Cell::Undefined(cell) => cells.get_key_value(cell),
            _ => None,
        };
        for (_, m) in self.modules() {
            for (_, i) in m.instances() {
                let Some((cell, known)) = of(i) else { continue };
                for p in i.pins() {
                    let Some((pin, d)) = known.get_key_value(p.name) else {
                        continue;
                    };
                    check_driven(Some(*d), p.bits).map_err(|e| (cell.clone(), pin.clone(), e))?;
                }
            }
        }
        for m in self.modules.iter_mut() {
            for i in m.instances.iter_mut() {
                let Some((_, known)) = of(i) else { continue };
                for p in &mut i.pins {
                    p.direction = known.get(&p.name).copied().or(p.direction);
                }
            }
        }
        for (cell, pins) in cells {
            self.directions.entry(cell).or_default().extend(pins);
        }
        Ok(())
    }

    /// Sets a parameter of an instance to a value written as in Verilog, or
    /// removes it. Only cells that the netlist does not define have some.
    pub fn set_parameter(
        &mut self,
        module: ModuleId,
        instance: InstanceId,
        name: &str,
        value: Option<&str>,
    ) -> Result<(), EditError> {
        let own = self.instance_name(module, instance)?;
        check_name(name)?;
        if let Some(v) = value.filter(|v| !is_value(v)) {
            return Err(EditError::InvalidValue(v.to_string()));
        }
        let m = self.structure_mut(module)?;
        let i = m.instances.get_mut(instance.index());
        let i = i.filter(|i| matches!(i.cell, Cell::Undefined(_)));
        let i = i.ok_or_else(|| EditError::Parameters(own.to_string()))?;
        let at = i.parameters.iter().position(|p| p.name == name);
        match (at, value) {
            (Some(at), Some(value)) => i.parameters[at].value = value.to_string(),
            (Some(at), None) => drop(i.parameters.remove(at)),
            (None, Some(value)) => i.parameters.push(Parameter {
                name: name.to_string(),
                value: value.to_string(),
            }),
            (None, None) => {}
        }
        Ok(())
    }

    /// Adds the assignment of `value` to `target`, each the lowest bit first.
    pub fn add_assign(
        &mut self,
        module: ModuleId,
        target: &[NetBit],
        value: &[NetBit],
    ) -> Result<(), EditError> {
        let m = self.structure_mut(module)?;
        m.check_bits(target)?;
        m.check_bits(value)?;
        if target.len() != value.len() || target.is_empty() {
            return Err(EditError::Width {
                expected: target.len().max(1),
                found: value.len(),
            });
        }
        if !target.iter().all(|b| matches!(b, NetBit::Net(..))) {
            return Err(EditError::NotNet);
        }
        m.push_assign(target.to_vec(), value.to_vec());
        Ok(())
    }

    /// Removes the assignment at `index` of [`Module::assigns`].
    pub fn remove_assign(&mut self, module: ModuleId, index: usize) -> Result<(), EditError> {
        let m = self.structure_mut(module)?;
        if index >= m.assigns.len() {
            return Err(EditError::Missing);
        }
        let removed = m.assigns.remove(index);
        m.count_others(&removed.target, false);
        m.count_others(&removed.value, false);
        Ok(())
    }
}
