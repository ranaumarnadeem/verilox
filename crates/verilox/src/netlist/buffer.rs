// SPDX-License-Identifier: Apache-2.0
//! Buffers put on a net and taken off it.

use std::collections::HashSet;

use verilox_elab::Direction;

use super::edit::check_name;
use super::logic::{Declared, Part, Role};
use super::{
    Cell, EditError, InstanceId, Module, ModuleId, NetBit, NetId, Netlist, Terminal, Terminals, Use,
};

impl Module {
    /// What a terminal is connected to.
    fn at(&self, terminal: &Terminal) -> Option<NetBit> {
        match terminal {
            Terminal::Port { name, bit } => {
                let port = self.port(name).filter(|p| *bit < p.width)?;
                Some(NetBit::Net(port.net?, *bit))
            }
            Terminal::Pin { instance, pin, bit } => {
                let instance = self.instances.get(instance.index())?;
                instance.pin(pin)?.bits.get(*bit as usize).copied()
            }
            Terminal::AssignTarget { index, bit } => {
                let assign = self.assigns.get(*index)?;
                assign.target.get(*bit as usize).copied()
            }
            Terminal::AssignValue { index, bit } => {
                let assign = self.assigns.get(*index)?;
                assign.value.get(*bit as usize).copied()
            }
            Terminal::Logic { net, bit, .. } => {
                let known = self.terminals(*net, *bit).all().any(|t| t == terminal);
                known.then_some(NetBit::Net(*net, *bit))
            }
        }
    }

    fn can_drive(&self, terminal: &Terminal) -> bool {
        match terminal {
            Terminal::Port { name, .. } => self
                .port(name)
                .is_some_and(|p| p.direction != Direction::Out),
            Terminal::Pin { instance, pin, .. } => {
                let instance = self.instances.get(instance.index());
                let direction = instance.and_then(|i| i.pin(pin)?.direction);
                direction.is_some_and(|d| d != Direction::In)
            }
            Terminal::AssignTarget { .. } => true,
            Terminal::AssignValue { .. } => false,
            Terminal::Logic { index, net, bit } => {
                let piece = self.logic.items.get(*index).into_iter();
                let mut uses = piece.flat_map(|p| &p.uses);
                uses.any(|a| {
                    let here = a.net == *net && (a.low..a.end).contains(bit);
                    here && a.role != Role::Reads
                })
            }
        }
    }

    /// Makes `new` the variable that `old` was, as the logic that wrote to
    /// `old` writes to `new` now.
    fn move_variable(&mut self, old: NetId, new: NetId) {
        let from = self.nets.get_mut(old.index());
        let declared = from
            .filter(|n| n.is_variable())
            .and_then(|n| n.declared.take());
        let to = self.nets.get_mut(new.index());
        if let Some((net, declared)) = to.zip(declared) {
            net.declared = Some(declared);
        }
    }

    /// A terminal as text: a port, `instance.pin` or `assign index`.
    #[doc(hidden)]
    pub fn describe(&self, terminal: &Terminal) -> String {
        match terminal {
            Terminal::Port { name, .. } => name.to_string(),
            Terminal::Pin { instance, pin, .. } => {
                let instance = self.instances.items.get(instance.index());
                format!("{}.{pin}", instance.map_or("", |i| &*i.name))
            }
            Terminal::AssignTarget { index, .. } | Terminal::AssignValue { index, .. } => {
                format!("assign {index}")
            }
            Terminal::Logic { index, .. } => format!("logic {index}"),
        }
    }

    /// Everything on a bit of a net but the pins of `without`, each once.
    fn others_on(&self, net: NetId, bit: u32, without: InstanceId) -> Vec<Terminal> {
        let found = self.terminals(net, bit);
        let drivers: HashSet<Terminal> = found.drivers.iter().cloned().collect();
        let loads = found.loads.into_iter().filter(|t| !drivers.contains(t));
        let all = found.drivers.into_iter().chain(loads).chain(found.unknown);
        all.filter(|t| !is_of(t, without)).collect()
    }

    /// Connects `terminals`, all on the bit `from`, to `to`. Ports stay.
    fn move_terminals(&mut self, terminals: &[Terminal], from: (NetId, u32), to: NetBit) {
        let old = NetBit::Net(from.0, from.1);
        let mut moved = Vec::new();
        for t in terminals {
            let bit = match t {
                Terminal::Port { .. } => continue,
                Terminal::Pin { instance, pin, bit } => {
                    let Some(i) = self.instances.get_mut(instance.index()) else {
                        continue;
                    };
                    let Some(k) = i.pins.iter().position(|p| p.name == *pin) else {
                        continue;
                    };
                    let at = i.start(k) as u32 + bit;
                    let found = i.bits.get_mut(at as usize);
                    if let Some(b) = found.filter(|b| **b == old) {
                        *b = to;
                        moved.push(Use {
                            instance: *instance,
                            at,
                        });
                    }
                    continue;
                }
                Terminal::AssignTarget { index, bit } => {
                    let assign = self.assigns.get_mut(*index);
                    assign.and_then(|a| a.target.get_mut(*bit as usize))
                }
                Terminal::AssignValue { index, bit } => {
                    let assign = self.assigns.get_mut(*index);
                    assign.and_then(|a| a.value.get_mut(*bit as usize))
                }
                Terminal::Logic { index, .. } => {
                    let NetBit::Net(new, bit) = to else { continue };
                    let name = match self[new].width {
                        1 => Part::Net(new),
                        _ => Part::Bit(new, bit),
                    };
                    let writes = self.can_drive(t) && self[from.0].is_variable();
                    self.logic.move_item(*index as u32, from.0, &name);
                    if writes {
                        self.move_variable(from.0, new);
                    }
                    continue;
                }
            };
            if let Some(b) = bit.filter(|b| **b == old) {
                *b = to;
                self.count_others(&[old], false);
                self.count_others(&[to], true);
            }
        }
        let gone: HashSet<Use> = moved.iter().copied().collect();
        if let Some(uses) = self.uses.get_mut(from.0.index()) {
            uses.retain(|u| !gone.contains(u));
        }
        if let NetBit::Net(net, _) = to {
            if let Some(uses) = self.uses.get_mut(net.index()) {
                uses.extend(moved);
            }
        }
    }
}

fn is_of(terminal: &Terminal, id: InstanceId) -> bool {
    matches!(terminal, Terminal::Pin { instance, .. } if *instance == id)
}

impl Terminals {
    fn all(&self) -> impl Iterator<Item = &Terminal> {
        self.drivers.iter().chain(&self.loads).chain(&self.unknown)
    }
}

impl Netlist {
    /// Whether a terminal can be connected to another net: to `new`, or to one
    /// of its own. A port cannot, and logic only when it names a net of one
    /// bit and nothing else has to know.
    fn can_move(&self, module: ModuleId, terminal: &Terminal, new: Option<NetId>) -> bool {
        let m = &self[module];
        let (index, net) = match terminal {
            Terminal::Port { .. } => return false,
            Terminal::Pin { instance, pin, .. } => {
                let port = match m[*instance].cell {
                    Cell::Module(cell) => self[cell].port(pin),
                    _ => None,
                };
                return port.is_none_or(|p| p.is_vector);
            }
            Terminal::AssignTarget { .. } | Terminal::AssignValue { .. } => return true,
            Terminal::Logic { index, net, .. } => (index, *net),
        };
        let is_named = m.logic.items.get(*index).is_some_and(|p| p.names(net));
        let fits = new.is_none_or(|new| {
            let is_wire = m[new].is_plain() && m[new].width == 1;
            let takes = is_wire || !m[net].is_variable() || !m.can_drive(terminal);
            let piece = m.logic.items.get(*index);
            takes && !piece.is_some_and(|p| p.hides(&m[new].name))
        });
        // `y[0]` of a net with a range cannot get another name.
        let is_scalar = m[net].range.is_none();
        is_scalar && is_named && !m.logic.named.contains(&net) && fits
    }

    /// What a pin of one bit is connected to, when it can have `direction`.
    fn buffer_pin(
        &self,
        module: ModuleId,
        buffer: InstanceId,
        pin: &str,
        direction: Direction,
    ) -> Result<NetBit, EditError> {
        check_name(pin)?;
        let i = &self.structure(module)?[buffer];
        let (known, bits) = match (i.pin(pin), &i.cell) {
            (Some(p), _) => (p.direction, p.bits),
            (None, Cell::Undefined(cell)) => (self.direction(cell, pin), &[][..]),
            (None, _) => return Err(EditError::NoPort(pin.to_string())),
        };
        if known.is_some_and(|d| d != direction) {
            return Err(EditError::NoPort(pin.to_string()));
        }
        match (bits, &i.cell) {
            ([bit], _) => Ok(*bit),
            ([], Cell::Undefined(_)) => Ok(NetBit::Open),
            _ => Err(EditError::Width {
                expected: 1,
                found: bits.len(),
            }),
        }
    }

    /// The input and the output of a buffer.
    fn buffer_pins(
        &self,
        module: ModuleId,
        buffer: InstanceId,
        input: &str,
        output: &str,
    ) -> Result<(NetBit, NetBit), EditError> {
        let name = self.instance_name(module, buffer)?;
        if self.structure(module)?[buffer].range.is_some() {
            return Err(EditError::Array(name.to_string()));
        }
        let from = self.buffer_pin(module, buffer, input, Direction::In)?;
        let to = self.buffer_pin(module, buffer, output, Direction::Out)?;
        match input == output {
            true => Err(EditError::NoPort(output.to_string())),
            false => Ok((from, to)),
        }
    }

    /// Puts an instance between a bit of a net and some of its loads, which
    /// [`Module::terminals`] lists. The pins `input` and `output` have one bit
    /// and are open. The loads move to a new net, named after the instance and
    /// its output. A port cannot move, and neither can logic that uses a net of
    /// several bits: when one is among the loads, everything else on the bit
    /// moves instead.
    pub fn insert_buffer(
        &mut self,
        module: ModuleId,
        loads: &[Terminal],
        buffer: InstanceId,
        input: &str,
        output: &str,
    ) -> Result<NetId, EditError> {
        let (from, to) = self.buffer_pins(module, buffer, input, output)?;
        for (pin, bit) in [(input, from), (output, to)] {
            if bit != NetBit::Open {
                return Err(EditError::InUse(pin.to_string()));
            }
        }
        let m = self.structure(module)?;
        let first = loads.first().ok_or(EditError::Missing)?;
        let place = m.at(first).ok_or(EditError::Missing)?;
        for t in loads {
            if m.at(t).ok_or(EditError::Missing)? != place {
                return Err(EditError::OtherNet(m.describe(t)));
            }
            if m.can_drive(t) {
                return Err(EditError::Driver(m.describe(t)));
            }
        }
        let NetBit::Net(net, bit) = place else {
            return Err(EditError::OtherNet(m.describe(first)));
        };
        let stays = |t: &Terminal| !self.can_move(module, t, None);
        let has_fixed = loads.iter().any(stays);
        let moved = match has_fixed {
            true => {
                self.check_unnamed(&m[net].name)?;
                let stay: HashSet<&Terminal> = loads.iter().collect();
                let mut all = m.others_on(net, bit, buffer);
                all.retain(|t| !stay.contains(t));
                if let Some(t) = all.iter().find(|t| stays(t)) {
                    return Err(EditError::Logic(m.describe(t)));
                }
                all
            }
            false => loads.to_vec(),
        };
        let name = m.free_name(&format!("{}_{output}", m[buffer].name));
        // The drivers that move are combined as they were.
        let wired = m[net].wired().filter(|_| has_fixed);
        let new = self.add_net(module, &name, 1)?;
        let new_bit = NetBit::Net(new, 0);
        let m = self.structure_mut(module)?;
        if let Some(net) = m.nets.get_mut(new.index()).filter(|_| wired.is_some()) {
            net.declared = Some(Box::new(Declared {
                variable: None,
                wired,
                ty: None,
                initial: Vec::new(),
            }));
        }
        m.move_terminals(&moved, (net, bit), new_bit);
        let (from, to) = match has_fixed {
            true => (new_bit, place),
            false => (place, new_bit),
        };
        self.connect(module, buffer, input, &[from])?;
        self.connect(module, buffer, output, &[to])?;
        Ok(new)
    }

    /// Removes an instance that passes `input` on to `output`, one bit each,
    /// and connects the loads of its output to what its input is connected
    /// to. A net that nothing is left on is removed. An assignment takes the
    /// place of the instance when both nets have to stay: they are ports, or
    /// the text of a module names them.
    ///
    /// Pins of unknown direction on the output count as loads.
    pub fn remove_buffer(
        &mut self,
        module: ModuleId,
        buffer: InstanceId,
        input: &str,
        output: &str,
    ) -> Result<(), EditError> {
        let (from, to) = self.buffer_pins(module, buffer, input, output)?;
        let m = self.structure(module)?;
        self.check_unnamed(&m[buffer].name)?;
        let connected = |b: &NetBit| *b != NetBit::Open;
        for p in m[buffer].pins().filter(|p| p.name != output) {
            if p.direction == Some(Direction::Out) && p.bits.iter().any(connected) {
                return Err(EditError::InUse(p.name.to_string()));
            }
        }
        let (net, bit) = match to {
            NetBit::Net(net, bit) => (net, bit),
            NetBit::Open => return self.remove_instance(module, buffer),
            NetBit::Const(_) => return Err(EditError::NotNet),
        };
        let loads = m.others_on(net, bit, buffer);
        if let Some(driver) = loads.iter().find(|t| m.can_drive(t)) {
            return Err(EditError::Driver(m.describe(driver)));
        }
        let stays = |net: NetId, on: &[Terminal], new: NetBit| {
            let new = match new {
                NetBit::Net(net, _) => Some(net),
                _ => None,
            };
            let is_logic = |t: &Terminal| matches!(t, Terminal::Logic { .. });
            let fixed =
                |t: &Terminal| !self.can_move(module, t, new) || new.is_none() && is_logic(t);
            on.iter().any(fixed) || self.check_unnamed(&m[net].name).is_err()
        };
        if from == to || from == NetBit::Open {
            return self.remove_instance(module, buffer);
        }
        let moves = match from {
            _ if !stays(net, &loads, from) => Some((loads, (net, bit), from)),
            NetBit::Net(source, source_bit) => {
                let on = m.others_on(source, source_bit, buffer);
                let drivers = on.iter().filter(|t| m.can_drive(t)).count();
                let is_combined = drivers > 1 && m[source].wired() != m[net].wired();
                let moves = !is_combined && !stays(source, &on, to);
                moves.then_some((on, (source, source_bit), to))
            }
            _ => None,
        };
        self.remove_instance(module, buffer)?;
        let Some((terminals, old, new)) = moves else {
            return self.add_assign(module, &[to], &[from]);
        };
        self.structure_mut(module)?
            .move_terminals(&terminals, old, new);
        match self.remove_net(module, old.0) {
            Err(EditError::InUse(_)) => Ok(()),
            done => done,
        }
    }
}
