// SPDX-License-Identifier: Apache-2.0
//! Instances replaced by what is in them, and modules copied for each.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use verilox_elab::internal::MAX_INSTANCES;
use verilox_elab::Direction;

use super::logic::{Access, Part, Piece};
use super::{
    Cell, EditError, Instance, InstanceId, Module, ModuleId, Net, NetBit, NetId, Netlist, Port,
    Terminal,
};

/// What takes the place of the nets and names of a module in the one around it.
struct Moved {
    /// The bits of each net.
    bits: Vec<Vec<NetBit>>,
    /// The name of each net that logic names.
    names: HashMap<NetId, Part>,
    /// The names of what the logic declares.
    own: HashMap<Arc<str>, Arc<str>>,
}

impl Moved {
    fn bits(&self, bits: &[NetBit]) -> Vec<NetBit> {
        let one = |b: &NetBit| match *b {
            NetBit::Net(net, bit) => {
                let place = self.bits.get(net.index());
                let found = place.and_then(|p| p.get(bit as usize));
                found.copied().unwrap_or(NetBit::Open)
            }
            other => other,
        };
        bits.iter().map(one).collect()
    }

    fn parts(&self, parts: &[Part]) -> Vec<Part> {
        let one = |p: &Part| match p {
            Part::Net(net) => self.names.get(net).unwrap_or(p).clone(),
            Part::Bit(net, bit) => match self.names.get(net) {
                Some(Part::Net(new)) => Part::Bit(*new, *bit),
                other => other.unwrap_or(p).clone(),
            },
            Part::Own(name) => Part::Own(self.own.get(name).unwrap_or(name).clone()),
            Part::Text(_) => p.clone(),
        };
        parts.iter().map(one).collect()
    }

    fn piece(&self, piece: &Piece) -> Piece {
        let mut uses = Vec::new();
        for a in &piece.uses {
            let place = match self.names.get(&a.net) {
                Some(Part::Net(net)) => (*net, 0),
                Some(Part::Bit(net, bit)) => (*net, *bit),
                _ => continue,
            };
            uses.push(Access {
                net: place.0,
                low: a.low + place.1,
                end: a.end + place.1,
                role: a.role,
            });
        }
        Piece {
            parts: self.parts(&piece.parts),
            cells: piece.cells.clone(),
            uses,
            has_paths: piece.has_paths,
        }
    }

    fn net(&self, name: Arc<str>, net: &Net) -> Net {
        let mut new = Net {
            name,
            ..net.clone()
        };
        if let Some(d) = &mut new.declared {
            d.initial = self.parts(&d.initial);
            if let Some(ty) = &mut d.ty {
                ty.text = self.parts(&ty.text);
            }
        }
        new
    }
}

impl Module {
    /// What the net of a port of `inner` can be called here when `outer` is
    /// connected to it: logic that names it needs one name for all of it.
    fn name_for(&self, inner: &Module, port: &Port, outer: &[NetBit]) -> Option<Part> {
        let of_port = port.net?;
        let net = &inner[of_port];
        let NetBit::Net(id, low) = *outer.first()? else {
            return None;
        };
        let other = &self[id];
        let is_hidden = inner.logic.hides(of_port, &other.name);
        // A variable has one driver.
        let is_driven = port.direction != Direction::In;
        if net.is_variable() || is_hidden || is_driven && other.is_variable() {
            return None;
        }
        let wired = |n: &Net| n.declared.as_ref().and_then(|d| d.wired);
        let mut bits = (0..).zip(outer);
        if other.width as usize == outer.len()
            && bits.all(|(k, b)| *b == NetBit::Net(id, k))
            && net.is_like(other)
            && wired(net) == wired(other)
        {
            return Some(Part::Net(id));
        }
        let is_one_bit = net.is_plain() && net.range.is_none();
        is_one_bit.then_some(Part::Bit(id, low))
    }

    /// Whether a port of `inner` keeps an instance of it in its place: the port
    /// joins two nets, and logic names the one inside.
    fn is_fixed(&self, instance: InstanceId, inner: &Module) -> bool {
        self[instance].pins().zip(&inner.ports).any(|(pin, p)| {
            let joins = p.direction == Direction::InOut;
            let is_open = pin.bits.iter().all(|b| *b == NetBit::Open);
            let named = p
                .net
                .is_some_and(|n| inner.logic.uses(n) || !inner[n].is_plain());
            joins && named && !is_open && self.name_for(inner, p, pin.bits).is_none()
        })
    }

    /// Whether a bit of a port can be replaced by `outer`, which is no net:
    /// nothing inside drives a constant, and an open bit joins nothing.
    fn can_replace(&self, net: NetId, bit: u32, outer: NetBit) -> bool {
        let found = self.terminals(net, bit);
        let inside = |t: &&Terminal| !matches!(t, Terminal::Port { .. });
        let drivers = found.drivers.iter().filter(inside).count();
        if matches!(outer, NetBit::Const(_)) {
            return drivers == 0;
        }
        let known = found.drivers.iter().chain(&found.loads).filter(inside);
        let known: HashSet<&Terminal> = known.collect();
        let pins = known.iter().all(|t| matches!(t, Terminal::Pin { .. }));
        found.unknown.is_empty() && known.len() <= 1 && pins
    }

    /// Puts what is in `inner` in the place of an instance of it.
    fn inline(&mut self, id: InstanceId, inner: &Module) {
        let Some(instance) = self.instances.get(id.index()).cloned() else {
            return;
        };
        self.drop_instance(id, &instance.name);
        let ports: HashMap<NetId, usize> = inner
            .ports
            .iter()
            .enumerate()
            .filter_map(|(k, p)| Some((p.net?, k)))
            .collect();
        let path = |name: &str| format!("{}.{name}", instance.name);
        let mut moved = Moved {
            bits: vec![Vec::new(); inner.nets.items.len()],
            names: HashMap::new(),
            own: HashMap::new(),
        };
        let mut own: Vec<&Arc<str>> = inner.logic.own.iter().collect();
        own.sort_unstable();
        for name in own {
            let new: Arc<str> = self.free_name(&path(name)).into();
            self.logic.own.insert(new.clone());
            moved.own.insert(name.clone(), new);
        }
        for (net_id, net) in inner.nets() {
            let copy = |m: &mut Module| {
                let name = m.free_name(&path(&net.name)).into();
                let new = moved.net(name, net);
                m.logic.note_net(&new);
                m.push_net(new)
            };
            let Some(&port) = ports.get(&net_id) else {
                let new = copy(self);
                moved.bits[net_id.index()] = self.bits(new);
                moved.names.insert(net_id, Part::Net(new));
                continue;
            };
            let outer = instance.pin_at(port).bits;
            let port = &inner.ports[port];
            let is_input = port.direction == Direction::In;
            let is_variable = |b: &NetBit| match b {
                NetBit::Net(net, _) => self[*net].is_variable(),
                _ => false,
            };
            // A gate inside cannot drive a variable (LRM 28.3).
            let drives_variable = !is_input && outer.iter().any(is_variable);
            if inner.logic.uses(net_id) || !net.is_plain() || drives_variable {
                if let Some(name) = self.name_for(inner, port, outer) {
                    moved.bits[net_id.index()] = outer.to_vec();
                    moved.names.insert(net_id, name);
                    continue;
                }
                let new = copy(self);
                let bits = self.bits(new);
                self.join(port.direction, &bits, outer);
                moved.bits[net_id.index()] = bits;
                moved.names.insert(net_id, Part::Net(new));
                continue;
            }
            let mut own = None;
            let mut place = Vec::new();
            for (bit, &outer) in (0..).zip(outer) {
                let direct = match outer {
                    NetBit::Net(..) => true,
                    NetBit::Const(_) => is_input && inner.can_replace(net_id, bit, outer),
                    NetBit::Open => inner.can_replace(net_id, bit, outer),
                };
                if direct {
                    place.push(outer);
                    continue;
                }
                let new = *own.get_or_insert_with(|| copy(self));
                let new = NetBit::Net(new, bit);
                if outer != NetBit::Open {
                    self.push_assign(vec![new], vec![outer]);
                }
                place.push(new);
            }
            moved.bits[net_id.index()] = place;
        }
        for (_, i) in inner.instances() {
            let copy = Instance {
                name: self.free_name(&path(&i.name)).into(),
                bits: moved.bits(&i.bits),
                ..i.clone()
            };
            self.push_instance(copy);
        }
        for a in &inner.assigns {
            self.push_assign(moved.bits(&a.target), moved.bits(&a.value));
        }
        self.logic
            .outside
            .extend(inner.logic.outside.iter().cloned());
        for piece in &inner.logic.head {
            self.logic.push_head(moved.piece(piece));
        }
        for piece in &inner.logic.declarations {
            self.logic.push_declaration(moved.piece(piece));
        }
        for piece in &inner.logic.items {
            self.logic.push_item(moved.piece(piece));
        }
    }

    /// Assigns between the net of a port, `inner`, and what is connected to it.
    fn join(&mut self, direction: Direction, inner: &[NetBit], outer: &[NetBit]) {
        let pairs = inner.iter().copied().zip(outer.iter().copied());
        let (target, value): (Vec<NetBit>, Vec<NetBit>) = match direction {
            Direction::In => pairs.filter(|(_, o)| *o != NetBit::Open).unzip(),
            _ => {
                let nets = pairs.filter(|(_, o)| matches!(o, NetBit::Net(..)));
                nets.map(|(i, o)| (o, i)).unzip()
            }
        };
        if !target.is_empty() {
            self.push_assign(target, value);
        }
    }

    /// The modules of the instances here, without those in text.
    fn children(&self) -> impl DoubleEndedIterator<Item = (InstanceId, ModuleId)> {
        let found = self.instances().filter_map(|(id, i)| match i.cell {
            Cell::Module(cell) => Some((id, cell)),
            _ => None,
        });
        found.collect::<Vec<_>>().into_iter()
    }
}

impl Netlist {
    /// `top` and the modules below it.
    pub(super) fn below(&self, top: ModuleId) -> HashSet<ModuleId> {
        let mut seen = HashSet::from([top]);
        let mut todo = vec![top];
        while let Some(id) = todo.pop() {
            todo.extend(self[id].submodules().filter(|c| seen.insert(*c)));
        }
        seen
    }

    fn has_text_below(&self, module: ModuleId) -> bool {
        let has_text = |m: &Module| m.is_text() || m.logic.has_paths();
        self.below(module).iter().any(|&id| has_text(&self[id]))
    }

    /// Whether what is in a module can be put in the place of an instance.
    fn can_inline(&self, module: ModuleId, instance: InstanceId, cell: ModuleId) -> bool {
        let (m, inner) = (&self[module], &self[cell]);
        let is_hidden = |name: &Arc<str>| {
            let is_own = m.logic.own.contains(name);
            is_own || m.net(name).is_some() || m.instance(name).is_some()
        };
        !inner.is_text()
            && !inner.logic.has_paths()
            && !inner.logic.outside.iter().any(is_hidden)
            && !m.is_fixed(instance, inner)
    }

    /// Whether an instance of `cell` can go: no text names it, or something
    /// in it from below.
    fn check_inline(&self, name: &str, cell: ModuleId) -> Result<(), EditError> {
        let inner = self.structure(cell)?;
        self.check_unnamed(name)?;
        if self.paths.is_empty() || !self.has_text_below(cell) {
            return Ok(());
        }
        self.check_unnamed(&inner.name)?;
        for (_, n) in inner.nets() {
            self.check_unnamed(&n.name)?;
        }
        for name in &inner.logic.own {
            self.check_unnamed(name)?;
        }
        inner
            .instances()
            .try_for_each(|(_, i)| self.check_unnamed(&i.name))
    }

    /// How many instances are below each module when every one is counted,
    /// those in text too.
    fn check_size(&self, top: ModuleId) -> Result<(), EditError> {
        let mut sizes: HashMap<ModuleId, usize> = HashMap::new();
        let mut todo = vec![(top, false)];
        while let Some((id, ready)) = todo.pop() {
            if sizes.contains_key(&id) {
                continue;
            }
            if !ready {
                todo.push((id, true));
                todo.extend(self[id].submodules().map(|c| (c, false)));
                continue;
            }
            let size = |c: &Cell| match c {
                Cell::Module(c) => sizes.get(c).copied().unwrap_or(0).saturating_add(1),
                _ => 1,
            };
            let size = self[id].cells().map(size).fold(0, usize::saturating_add);
            sizes.insert(id, size);
        }
        match sizes.get(&top).is_some_and(|&n| n > MAX_INSTANCES) {
            true => Err(EditError::TooLarge(self[top].name.to_string())),
            false => Ok(()),
        }
    }

    /// The name of an instance and the module it is one of.
    fn module_of(
        &self,
        module: ModuleId,
        instance: InstanceId,
    ) -> Result<(Arc<str>, ModuleId), EditError> {
        let name = self.instance_name(module, instance)?;
        match self[module][instance].cell {
            Cell::Module(cell) => Ok((name, cell)),
            _ => Err(EditError::Undefined(name.to_string())),
        }
    }

    fn inline(&mut self, module: ModuleId, instance: InstanceId, cell: ModuleId) {
        let at = cell.index();
        let Some(slot) = self.modules.get_mut(at) else {
            return;
        };
        let inner = std::mem::replace(slot, Module::new(""));
        if let Some(m) = self.modules.get_mut(module.index()) {
            m.inline(instance, &inner);
        }
        if let Some(slot) = self.modules.get_mut(at) {
            *slot = inner;
        }
    }

    /// Replaces an instance of a module by the nets, instances and assignments
    /// in the module. They get the name of the instance and a dot in front of
    /// their own. The module itself stays as it is.
    pub fn flatten_instance(
        &mut self,
        module: ModuleId,
        instance: InstanceId,
    ) -> Result<(), EditError> {
        let (name, cell) = self.module_of(module, instance)?;
        self.check_inline(&name, cell)?;
        if !self.can_inline(module, instance, cell) {
            return Err(EditError::Logic(name.to_string()));
        }
        self.inline(module, instance, cell);
        Ok(())
    }

    /// Flattens every instance in a module, and those that this brings. The
    /// instances of modules held as text stay, and so do those whose logic
    /// names something by a path, or an `inout` port that is not connected to
    /// one net. [`Netlist::keep_only`] removes the modules that are no longer
    /// in use.
    pub fn flatten(&mut self, module: ModuleId) -> Result<(), EditError> {
        self.structure(module)?;
        self.check_size(module)?;
        let mut checked = HashSet::new();
        let mut todo = vec![module];
        while let Some(id) = todo.pop() {
            for (instance, cell) in self[id].children() {
                if self.can_inline(id, instance, cell) {
                    self.check_inline(&self[id][instance].name, cell)?;
                    if checked.insert(cell) {
                        todo.push(cell);
                    }
                }
            }
        }
        let mut from = 0;
        while from < self[module].instances.items.len() {
            let id = InstanceId::new(from);
            from += 1;
            let found = self[module].instances.get(id.index());
            if let Some(Cell::Module(cell)) = found.map(|i| i.cell.clone()) {
                if checked.contains(&cell) && self.can_inline(module, id, cell) {
                    self.inline(module, id, cell);
                }
            }
        }
        Ok(())
    }

    /// Whether a module can get a copy under another name.
    fn check_copy(&self, module: ModuleId) -> Result<(), EditError> {
        let name = &self.structure(module)?.name;
        match self.has_text_below(module) {
            true => self.check_unnamed(name),
            false => Ok(()),
        }
    }

    /// How many instances of each module there are.
    fn counts(&self) -> HashMap<ModuleId, usize> {
        let mut counts = HashMap::new();
        for id in self.modules().flat_map(|(_, m)| m.submodules()) {
            *counts.entry(id).or_insert(0) += 1;
        }
        counts
    }

    /// The names that a module cannot get.
    fn module_names(&self) -> HashSet<Arc<str>> {
        let cells = self.modules().flat_map(|(_, m)| m.cells());
        let undefined = cells.filter_map(|c| match c {
            Cell::Undefined(name) => Some(name.clone()),
            _ => None,
        });
        undefined.chain(self.names.keys().cloned()).collect()
    }

    /// Copies a module and makes an instance one of the copy.
    fn copy_for(
        &mut self,
        module: ModuleId,
        instance: InstanceId,
        cell: ModuleId,
        name: Arc<str>,
    ) -> ModuleId {
        let mut copy = self[cell].clone();
        copy.name = name.clone();
        let new = ModuleId::new(self.modules.push(copy));
        self.names.insert(name, new);
        let m = self.modules.get_mut(module.index());
        if let Some(i) = m.and_then(|m| m.instances.get_mut(instance.index())) {
            i.cell = Cell::Module(new);
        }
        new
    }

    /// Gives an instance a module that no other instance has, to edit it
    /// alone: its own one, or a copy named as in [`Netlist::uniquify`].
    pub fn make_unique(
        &mut self,
        module: ModuleId,
        instance: InstanceId,
    ) -> Result<ModuleId, EditError> {
        let (_, cell) = self.module_of(module, instance)?;
        self.structure(cell)?;
        if self.counts().get(&cell) == Some(&1) {
            return Ok(cell);
        }
        self.check_copy(cell)?;
        let name = Copies::new(self).name(&self[cell].name);
        Ok(self.copy_for(module, instance, cell, name))
    }

    /// Gives every instance below `top` a module of its own. The first instance
    /// of a module keeps it, the others get copies named `name_1`, `name_2`
    /// and so on. Modules held as text, and the instances in them, stay
    /// shared.
    pub fn uniquify(&mut self, top: ModuleId) -> Result<(), EditError> {
        self.structure(top)?;
        self.check_size(top)?;
        let mut counts = self.counts();
        let mut shared = HashSet::new();
        for id in self.below(top) {
            for (_, cell) in self[id].children() {
                shared.insert(cell);
            }
        }
        for &cell in shared.iter().filter(|&&c| !self[c].is_text()) {
            self.check_copy(cell)?;
        }
        let mut copies = Copies::new(self);
        let mut todo = VecDeque::from([top]);
        while let Some(id) = todo.pop_front() {
            // The last ones get the copies, so that the first keeps its module.
            for (instance, cell) in self[id].children().rev() {
                if self[cell].is_text() {
                    continue;
                }
                let count = counts.entry(cell).or_insert(1);
                if *count < 2 {
                    todo.push_back(cell);
                    continue;
                }
                *count -= 1;
                let name = copies.name(&self[cell].name);
                let new = self.copy_for(id, instance, cell, name);
                counts.insert(new, 1);
                for (_, c) in self[new].children() {
                    *counts.entry(c).or_insert(0) += 1;
                }
                todo.push_back(new);
            }
        }
        Ok(())
    }

    /// Removes every module but `tops` and those below them.
    pub fn keep_only(&mut self, tops: &[ModuleId]) -> Result<(), EditError> {
        let mut kept = HashSet::new();
        for &top in tops {
            self.modules.get(top.index()).ok_or(EditError::Missing)?;
            kept.extend(self.below(top));
        }
        let ids: Vec<ModuleId> = self.modules().map(|(id, _)| id).collect();
        for id in ids.into_iter().filter(|id| !kept.contains(id)) {
            self.names.remove(&self[id].name.clone());
            self.modules.remove(id.index());
        }
        Ok(())
    }
}

/// Names for the copies of modules.
struct Copies {
    taken: HashSet<Arc<str>>,
    /// The last number for each name.
    last: HashMap<Arc<str>, usize>,
}

impl Copies {
    fn new(netlist: &Netlist) -> Copies {
        Copies {
            taken: netlist.module_names(),
            last: HashMap::new(),
        }
    }

    fn name(&mut self, of: &Arc<str>) -> Arc<str> {
        let last = self.last.entry(of.clone()).or_insert(0);
        loop {
            *last += 1;
            let name: Arc<str> = format!("{of}_{last}").into();
            if self.taken.insert(name.clone()) {
                return name;
            }
        }
    }
}
