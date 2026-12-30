// SPDX-License-Identifier: Apache-2.0
//! Instances replaced by what is in them, and modules copied for each.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use verilox_elab::internal::MAX_INSTANCES;
use verilox_elab::Direction;

use super::{
    Cell, EditError, Instance, InstanceId, Module, ModuleId, Net, NetBit, NetId, Netlist, Terminal,
};

impl Module {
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
        let mut places: Vec<Vec<NetBit>> = vec![Vec::new(); inner.nets.items.len()];
        for (net_id, net) in inner.nets() {
            let copy = |m: &mut Module| {
                let name = m.free_name(&path(&net.name)).into();
                m.push_net(Net {
                    name,
                    ..net.clone()
                })
            };
            let Some(&port) = ports.get(&net_id) else {
                let new = copy(self);
                places[net_id.index()] = self.bits(new);
                continue;
            };
            let is_input = inner.ports[port].direction == Direction::In;
            let mut own = None;
            let mut place = Vec::new();
            for (bit, &outer) in (0..).zip(instance.pin_at(port).bits) {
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
            places[net_id.index()] = place;
        }
        let placed = |bits: &[NetBit]| -> Vec<NetBit> {
            let one = |b: &NetBit| match *b {
                NetBit::Net(net, bit) => {
                    let place = places.get(net.index());
                    let found = place.and_then(|p| p.get(bit as usize));
                    found.copied().unwrap_or(NetBit::Open)
                }
                other => other,
            };
            bits.iter().map(one).collect()
        };
        for (_, i) in inner.instances() {
            let copy = Instance {
                name: self.free_name(&path(&i.name)).into(),
                bits: placed(&i.bits),
                ..i.clone()
            };
            self.push_instance(copy);
        }
        for a in &inner.assigns {
            self.push_assign(placed(&a.target), placed(&a.value));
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
        self.below(module).iter().any(|&id| self[id].is_text())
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
        self.inline(module, instance, cell);
        Ok(())
    }

    /// Flattens every instance in a module, and those that this brings. The
    /// instances of modules held as text stay. [`Netlist::keep_only`] removes
    /// the modules that are no longer in use.
    pub fn flatten(&mut self, module: ModuleId) -> Result<(), EditError> {
        self.structure(module)?;
        self.check_size(module)?;
        for id in self.below(module) {
            for (instance, cell) in self[id].children() {
                if !self[cell].is_text() {
                    self.check_inline(&self[id][instance].name, cell)?;
                }
            }
        }
        let mut from = 0;
        while from < self[module].instances.items.len() {
            let id = InstanceId::new(from);
            from += 1;
            let found = self[module].instances.get(id.index());
            if let Some(Cell::Module(cell)) = found.map(|i| i.cell.clone()) {
                if !self[cell].is_text() {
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
