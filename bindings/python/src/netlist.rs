// SPDX-License-Identifier: Apache-2.0
//! Netlists: handles of a netlist, a module, a net, a bit and an instance.
//! Each reads and edits the netlist that it belongs to.

use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

use pyo3::exceptions::{PyIndexError, PyKeyError, PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyInt, PySlice, PyString};
use verilox::elab::Direction;
use verilox::netlist::{
    self as nl, Cell, EditError, InstanceId, ModuleId, NetBit, NetId, Terminal, Terminals,
};
use verilox::value::Bit;

use super::{diagnostic, lock, os_error, parameter_value, Design, Diagnostic};

fn refused(e: EditError) -> PyErr {
    PyValueError::new_err(e.to_string())
}

fn missing(what: &str, name: &str, place: &str) -> PyErr {
    PyKeyError::new_err(format!("no {what} '{name}' in {place}"))
}

fn direction(text: &str) -> PyResult<Direction> {
    match text {
        "input" => Ok(Direction::In),
        "output" => Ok(Direction::Out),
        "inout" => Ok(Direction::InOut),
        _ => Err(PyValueError::new_err(format!(
            "the direction is 'input', 'output' or 'inout', not '{text}'"
        ))),
    }
}

/// Attributes or parameters as a dict of texts.
fn texts<'py>(
    py: Python<'py>,
    items: Vec<(String, Option<String>)>,
) -> PyResult<Bound<'py, PyDict>> {
    let dict = PyDict::new(py);
    for (name, value) in items {
        dict.set_item(name, value)?;
    }
    Ok(dict)
}

fn attributes(list: &[nl::Attribute]) -> Vec<(String, Option<String>)> {
    let one = |a: &nl::Attribute| (a.name.clone(), a.value.clone());
    list.iter().map(one).collect()
}

/// The modules of a design as nets and instances, each held once for all its
/// instances. `Design.netlist()` makes one from a design, `Netlist()` an empty
/// one. Its modules, nets and instances can be edited, and `verilog()` writes
/// the result. An edit that breaks a rule raises `ValueError` and changes
/// nothing.
#[pyclass(module = "verilox", frozen)]
pub struct Netlist {
    inner: Mutex<nl::Netlist>,
    diagnostics: Vec<Diagnostic>,
}

impl Netlist {
    pub(crate) fn of(design: &Bound<'_, Design>) -> PyResult<Netlist> {
        let c = &design.get().c;
        let inner = design.py().detach(|| c.netlist());
        let inner = inner.map_err(|e| PyValueError::new_err(e.to_string()))?;
        let found = inner.diagnostics.iter();
        Ok(Netlist {
            diagnostics: found.map(|d| diagnostic(&c.db, d)).collect(),
            inner: Mutex::new(inner),
        })
    }

    fn get(&self) -> MutexGuard<'_, nl::Netlist> {
        lock(&self.inner)
    }
}

#[pymethods]
impl Netlist {
    #[new]
    fn new() -> Netlist {
        Netlist {
            inner: Mutex::new(nl::Netlist::new()),
            diagnostics: Vec::new(),
        }
    }

    /// Constructs that the text of a module does not keep.
    #[getter]
    fn diagnostics(&self) -> Vec<Diagnostic> {
        self.diagnostics.clone()
    }

    /// The modules. Those of a design are in an order from the top down.
    #[getter]
    fn modules(slf: &Bound<'_, Self>) -> Vec<NetlistModule> {
        let ids: Vec<ModuleId> = slf.get().get().modules().map(|(id, _)| id).collect();
        let handle = |id| NetlistModule::new(slf.clone().unbind(), id);
        ids.into_iter().map(handle).collect()
    }

    /// The modules that no other one instantiates.
    #[getter]
    fn tops(slf: &Bound<'_, Self>) -> Vec<NetlistModule> {
        let ids = slf.get().get().tops();
        let handle = |id| NetlistModule::new(slf.clone().unbind(), id);
        ids.into_iter().map(handle).collect()
    }

    /// The module named `name`. Raises `KeyError` when there is none.
    fn module(slf: &Bound<'_, Self>, name: &str) -> PyResult<NetlistModule> {
        let id = slf.get().get().module(name);
        let id = id.ok_or_else(|| missing("module", name, "the netlist"))?;
        Ok(NetlistModule::new(slf.clone().unbind(), id))
    }

    /// Adds an empty module.
    fn add_module(slf: &Bound<'_, Self>, name: &str) -> PyResult<NetlistModule> {
        let id = slf.get().get().add_module(name).map_err(refused)?;
        Ok(NetlistModule::new(slf.clone().unbind(), id))
    }

    /// Tells the direction of a pin of a cell that the netlist does not define:
    /// `input`, `output` or `inout`. It holds for all instances of the cell.
    fn set_direction(&self, cell: &str, pin: &str, direction: &str) -> PyResult<()> {
        let direction = self::direction(direction)?;
        let done = self.get().set_direction(cell, pin, direction);
        done.map_err(refused)
    }

    /// Reads the directions of pins from a cell library, a Liberty file, as
    /// `set_direction` tells them one by one. Cells that the netlist defines keep
    /// those of their ports. Raises `OSError` when the file cannot be read, and
    /// `ValueError` when it is no library or an output is connected to a constant.
    fn read_liberty(&self, py: Python<'_>, path: PathBuf) -> PyResult<()> {
        let library = std::fs::read(&path).map_err(|e| os_error(py, &path, &e))?;
        let done = py.detach(|| self.get().read_liberty(&library));
        done.map_err(|e| PyValueError::new_err(format!("{}: {e}", path.display())))
    }

    /// Removes every module but `tops` and those below them.
    fn keep_only(slf: &Bound<'_, Self>, tops: Vec<Bound<'_, NetlistModule>>) -> PyResult<()> {
        let ids = tops.iter().map(|m| {
            let m = m.get();
            same(slf.as_unbound(), &m.netlist).map(|()| m.id)
        });
        let ids: Vec<ModuleId> = ids.collect::<PyResult<_>>()?;
        slf.get().get().keep_only(&ids).map_err(refused)
    }

    /// A copy to edit apart from this one.
    fn copy(&self, py: Python<'_>) -> Netlist {
        Netlist {
            inner: Mutex::new(py.detach(|| self.get().clone())),
            diagnostics: self.diagnostics.clone(),
        }
    }

    /// The netlist as Verilog.
    fn verilog(&self, py: Python<'_>) -> String {
        py.detach(|| self.get().verilog())
    }

    fn __repr__(&self) -> String {
        format!("<Netlist of {} modules>", self.get().modules().count())
    }
}

fn same(a: &Py<Netlist>, b: &Py<Netlist>) -> PyResult<()> {
    match a.is(b) {
        true => Ok(()),
        false => Err(PyValueError::new_err("it belongs to another netlist")),
    }
}

/// Equality, hash and access to the netlist of a handle.
macro_rules! handle {
    ($name:ident, $($id:ident),+) => {
        impl PartialEq for $name {
            fn eq(&self, other: &$name) -> bool {
                self.netlist.is(&other.netlist) $(&& self.$id == other.$id)+
            }
        }

        impl Hash for $name {
            fn hash<H: Hasher>(&self, state: &mut H) {
                (self.netlist.as_ptr() as usize, $(&self.$id),+).hash(state);
            }
        }

        impl $name {
            fn get(&self) -> MutexGuard<'_, nl::Netlist> {
                self.netlist.get().get()
            }
        }
    };
}

handle!(NetlistModule, id);
handle!(NetlistNet, module, id);
handle!(NetlistBit, module, id, index);
handle!(NetlistInstance, module, id);
handle!(Endpoint, module, terminal);

/// A module of a netlist. Two are equal when they are the same module of the
/// same netlist.
#[pyclass(module = "verilox", frozen, eq, hash)]
pub struct NetlistModule {
    netlist: Py<Netlist>,
    id: ModuleId,
}

impl NetlistModule {
    fn new(netlist: Py<Netlist>, id: ModuleId) -> NetlistModule {
        NetlistModule { netlist, id }
    }

    fn net_handle(&self, py: Python<'_>, id: NetId) -> NetlistNet {
        NetlistNet {
            netlist: self.netlist.clone_ref(py),
            module: self.id,
            id,
        }
    }

    fn instance_handle(&self, py: Python<'_>, id: InstanceId) -> NetlistInstance {
        NetlistInstance {
            netlist: self.netlist.clone_ref(py),
            module: self.id,
            id,
        }
    }

    fn place(&self) -> String {
        format!("module '{}'", self.name())
    }
}

#[pymethods]
impl NetlistModule {
    /// Name. Setting it renames the module, in its instances too.
    #[getter]
    fn name(&self) -> String {
        self.get()[self.id].name.to_string()
    }

    #[setter]
    fn set_name(&self, name: &str) -> PyResult<()> {
        self.get().rename_module(self.id, name).map_err(refused)
    }

    /// Whether the module is held as text as a whole, because it has interface
    /// ports, for example. It has ports only and cannot be edited.
    #[getter]
    fn is_text(&self) -> bool {
        self.get()[self.id].is_text()
    }

    /// Attributes of the definition with their values as Verilog text, `None`
    /// for one without a value.
    #[getter]
    fn attributes<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let list = attributes(&self.get()[self.id].attributes);
        texts(py, list)
    }

    /// The ports in declaration order.
    #[getter]
    fn ports(&self, py: Python<'_>) -> PyResult<Vec<NetlistPort>> {
        let ports = self.get()[self.id].ports().to_vec();
        let port = |p: nl::Port| {
            let net = p.net.map(|id| Py::new(py, self.net_handle(py, id)));
            Ok(NetlistPort {
                name: p.name.to_string(),
                direction: p.direction.as_str(),
                width: p.width,
                net: net.transpose()?,
            })
        };
        ports.into_iter().map(port).collect()
    }

    /// The nets, those of the ports among them.
    #[getter]
    fn nets(&self, py: Python<'_>) -> Vec<NetlistNet> {
        let ids: Vec<NetId> = self.get()[self.id].nets().map(|(id, _)| id).collect();
        let handle = |id| self.net_handle(py, id);
        ids.into_iter().map(handle).collect()
    }

    /// The instances, or only those of the module or cell named `cell`.
    #[pyo3(signature = (cell = None))]
    fn instances(&self, py: Python<'_>, cell: Option<&str>) -> Vec<NetlistInstance> {
        let ids: Vec<InstanceId> = {
            let netlist = self.get();
            let of = |i: &nl::Instance| cell.is_none_or(|c| netlist.cell_name(&i.cell) == c);
            let found = netlist[self.id].instances().filter(|(_, i)| of(i));
            found.map(|(id, _)| id).collect()
        };
        let handle = |id| self.instance_handle(py, id);
        ids.into_iter().map(handle).collect()
    }

    /// The assignments between nets: what is driven and what drives it, the
    /// lowest bit first.
    #[getter]
    fn assigns(&self, py: Python<'_>) -> PyResult<Vec<(Bits, Bits)>> {
        let assigns = self.get()[self.id].assigns().to_vec();
        let one = |a: nl::Assign| Ok((self.bits(py, &a.target)?, self.bits(py, &a.value)?));
        assigns.into_iter().map(one).collect()
    }

    /// What the module does besides connecting nets and instances, each item as
    /// Verilog: assignments that compute something, `always` blocks and so on.
    #[getter]
    fn logic(&self) -> Vec<String> {
        self.get()[self.id].logic().collect()
    }

    /// The net named `name`. Raises `KeyError` when there is none.
    fn net(&self, py: Python<'_>, name: &str) -> PyResult<NetlistNet> {
        let id = self.get()[self.id].net(name);
        let id = id.ok_or_else(|| missing("net", name, &self.place()))?;
        Ok(self.net_handle(py, id))
    }

    /// The instance named `name`. Raises `KeyError` when there is none.
    fn instance(&self, py: Python<'_>, name: &str) -> PyResult<NetlistInstance> {
        let id = self.get()[self.id].instance(name);
        let id = id.ok_or_else(|| missing("instance", name, &self.place()))?;
        Ok(self.instance_handle(py, id))
    }

    /// Adds a net of `width` bits.
    #[pyo3(signature = (name, width = 1))]
    fn add_net(&self, py: Python<'_>, name: &str, width: u32) -> PyResult<NetlistNet> {
        let id = self.get().add_net(self.id, name, width).map_err(refused)?;
        Ok(self.net_handle(py, id))
    }

    /// Adds a port, which is the net of that name. The instances of the module
    /// leave it open.
    #[pyo3(signature = (name, direction, width = 1))]
    fn add_port(
        &self,
        py: Python<'_>,
        name: &str,
        direction: &str,
        width: u32,
    ) -> PyResult<NetlistNet> {
        let direction = self::direction(direction)?;
        let id = self.get().add_port(self.id, name, direction, width);
        Ok(self.net_handle(py, id.map_err(refused)?))
    }

    /// Makes a port a plain net. The instances of the module lose the pin.
    fn remove_port(&self, name: &str) -> PyResult<()> {
        self.get().remove_port(self.id, name).map_err(refused)
    }

    /// Gives a port and its net another name, in the instances of the module
    /// too.
    fn rename_port(&self, old: &str, new: &str) -> PyResult<()> {
        self.get().rename_port(self.id, old, new).map_err(refused)
    }

    /// Adds an instance of `cell`: a module of the netlist, a gate such as
    /// `nand`, or else a cell that the netlist does not define. Its pins are
    /// open.
    fn add_instance(&self, py: Python<'_>, cell: &str, name: &str) -> PyResult<NetlistInstance> {
        let id = self.get().add_instance(self.id, cell, name);
        Ok(self.instance_handle(py, id.map_err(refused)?))
    }

    /// Adds the assignment of `value` to `target`, each written as for
    /// `NetlistInstance.connect`.
    fn add_assign(&self, target: &Bound<'_, PyAny>, value: &Bound<'_, PyAny>) -> PyResult<()> {
        let (target, value) = (self.read_bits(target)?, self.read_bits(value)?);
        let done = self.get().add_assign(self.id, &target, &value);
        done.map_err(refused)
    }

    /// Removes the assignment at `index` of `assigns`.
    fn remove_assign(&self, index: usize) -> PyResult<()> {
        self.get().remove_assign(self.id, index).map_err(refused)
    }

    /// Replaces every instance by what is in it, down to the cells. The net `n`
    /// in the instance `u` becomes `u.n`. An instance stays when its module is
    /// held as text, or when logic in it names something by a path or an
    /// `inout` port that is not connected to one net.
    fn flatten(&self, py: Python<'_>) -> PyResult<()> {
        let (netlist, id) = (self.netlist.get(), self.id);
        py.detach(|| netlist.get().flatten(id)).map_err(refused)
    }

    /// Gives every instance below the module a module of its own. The others
    /// than the first get copies named `name_1`, `name_2` and so on.
    fn uniquify(&self, py: Python<'_>) -> PyResult<()> {
        let (netlist, id) = (self.netlist.get(), self.id);
        py.detach(|| netlist.get().uniquify(id)).map_err(refused)
    }

    /// Removes the module, which no instance may use.
    fn remove(&self) -> PyResult<()> {
        self.get().remove_module(self.id).map_err(refused)
    }

    fn __repr__(&self) -> String {
        format!("<NetlistModule {}>", self.name())
    }
}

/// A bit in Python: a `NetlistBit`, the text of a constant or `None`.
type Bits = Vec<Option<Py<PyAny>>>;

impl NetlistModule {
    fn bits(&self, py: Python<'_>, bits: &[NetBit]) -> PyResult<Bits> {
        let one = |b: &NetBit| {
            Ok(Some(match b {
                NetBit::Net(id, index) => {
                    let bit = self.net_handle(py, *id).bit(py, *index);
                    Py::new(py, bit)?.into_any()
                }
                NetBit::Const(bit) => {
                    let digit = bit.to_char().to_string();
                    PyString::new(py, &digit).into_any().unbind()
                }
                _ => return Ok(None),
            }))
        };
        bits.iter().map(one).collect()
    }

    /// Reads what a pin or an assignment is given.
    fn read_bits(&self, value: &Bound<'_, PyAny>) -> PyResult<Vec<NetBit>> {
        let mut out = Vec::new();
        self.add_bits(value, true, &mut out)?;
        Ok(out)
    }

    fn check_here(&self, netlist: &Py<Netlist>, module: ModuleId) -> PyResult<()> {
        same(&self.netlist, netlist)?;
        match module == self.id {
            true => Ok(()),
            false => Err(PyValueError::new_err("the net belongs to another module")),
        }
    }

    fn add_bits(
        &self,
        value: &Bound<'_, PyAny>,
        list: bool,
        out: &mut Vec<NetBit>,
    ) -> PyResult<()> {
        if value.is_none() {
            out.push(NetBit::Open);
        } else if let Ok(net) = value.cast::<NetlistNet>() {
            let net = net.get();
            self.check_here(&net.netlist, net.module)?;
            let width = net.width();
            out.extend((0..width).map(|k| NetBit::Net(net.id, k)));
        } else if let Ok(bit) = value.cast::<NetlistBit>() {
            let bit = bit.get();
            self.check_here(&bit.netlist, bit.module)?;
            out.push(NetBit::Net(bit.id, bit.index));
        } else if let Some(bit) = constant(value)? {
            out.push(NetBit::Const(bit));
        } else if list && !value.is_instance_of::<PyString>() {
            for item in value.try_iter().map_err(|_| not_bits())? {
                self.add_bits(&item?, false, out)?;
            }
        } else {
            return Err(not_bits());
        }
        Ok(())
    }
}

fn not_bits() -> PyErr {
    PyTypeError::new_err(
        "expected a net, a bit of one, 0, 1, 'x', 'z', None or a list of these, the lowest bit first",
    )
}

/// `0` and `1` as a number or a text, `x` and `z` as a text.
fn constant(value: &Bound<'_, PyAny>) -> PyResult<Option<Bit>> {
    if value.is_instance_of::<PyInt>() && !value.is_instance_of::<PyBool>() {
        return match value.extract::<u8>() {
            Ok(0) => Ok(Some(Bit::Zero)),
            Ok(1) => Ok(Some(Bit::One)),
            _ => Err(PyValueError::new_err("a constant is one bit, 0 or 1")),
        };
    }
    let Ok(text) = value.cast::<PyString>() else {
        return Ok(None);
    };
    let text = text.to_string();
    let known = [Bit::Zero, Bit::One, Bit::X, Bit::Z];
    let found = known.into_iter().find(|b| text == b.to_char().to_string());
    Ok(found)
}

/// A port of a module in a netlist. `net` is the net inside, `None` in a
/// module held as text.
#[pyclass(module = "verilox", frozen, get_all)]
pub struct NetlistPort {
    name: String,
    direction: &'static str,
    width: u32,
    net: Option<Py<NetlistNet>>,
}

#[pymethods]
impl NetlistPort {
    fn __repr__(&self) -> String {
        format!("<NetlistPort {} {}>", self.direction, self.name)
    }
}

/// A net of a module in a netlist. `net[0]` is its lowest bit, whatever its
/// declared range is, and `net[4:8]` a list of bits. `len()` is the width. Two
/// are equal when they are the same net.
#[pyclass(module = "verilox", frozen, eq, hash)]
pub struct NetlistNet {
    netlist: Py<Netlist>,
    module: ModuleId,
    id: NetId,
}

impl NetlistNet {
    fn bit(&self, py: Python<'_>, index: u32) -> NetlistBit {
        NetlistBit {
            netlist: self.netlist.clone_ref(py),
            module: self.module,
            id: self.id,
            index,
        }
    }

    fn all(&self, py: Python<'_>, pick: impl Fn(Terminals) -> Vec<Terminal>) -> Vec<Endpoint> {
        let width = self.width();
        let bits = (0..width).flat_map(|k| self.bit(py, k).terminals(py, &pick));
        bits.collect()
    }

    fn only_bit(&self, py: Python<'_>) -> PyResult<NetlistBit> {
        match self.width() {
            1 => Ok(self.bit(py, 0)),
            width => Err(PyValueError::new_err(format!(
                "net '{}' has {width} bits: take one of them, such as net[0]",
                self.name()
            ))),
        }
    }
}

#[pymethods]
impl NetlistNet {
    /// Name. Setting it renames the net; that of a port has `rename_port`.
    #[getter]
    fn name(&self) -> String {
        self.get()[self.module][self.id].name.to_string()
    }

    #[setter]
    fn set_name(&self, name: &str) -> PyResult<()> {
        let done = self.get().rename_net(self.module, self.id, name);
        done.map_err(refused)
    }

    /// Number of bits.
    #[getter]
    fn width(&self) -> u32 {
        self.get()[self.module][self.id].width
    }

    /// The module that the net is in.
    #[getter]
    fn parent(&self, py: Python<'_>) -> NetlistModule {
        NetlistModule::new(self.netlist.clone_ref(py), self.module)
    }

    /// Attributes of the declaration with their values as Verilog text, `None`
    /// for one without a value.
    #[getter]
    fn attributes<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let list = attributes(&self.get()[self.module][self.id].attributes);
        texts(py, list)
    }

    /// What drives the bits of the net.
    #[getter]
    fn drivers(&self, py: Python<'_>) -> Vec<Endpoint> {
        self.all(py, |t| t.drivers)
    }

    /// What reads the bits of the net.
    #[getter]
    fn loads(&self, py: Python<'_>) -> Vec<Endpoint> {
        self.all(py, |t| t.loads)
    }

    /// Pins on the net whose direction is not known, see
    /// `Netlist.set_direction`, and logic that can do both.
    #[getter]
    fn unknown(&self, py: Python<'_>) -> Vec<Endpoint> {
        self.all(py, |t| t.unknown)
    }

    /// As `NetlistBit.insert_buffer`, for a net of one bit.
    #[pyo3(signature = (buffer, input, output, *, loads = None))]
    fn insert_buffer(
        &self,
        py: Python<'_>,
        buffer: &Bound<'_, NetlistInstance>,
        input: &str,
        output: &str,
        loads: Option<Vec<Bound<'_, Endpoint>>>,
    ) -> PyResult<NetlistNet> {
        let bit = self.only_bit(py)?;
        bit.insert_buffer(py, buffer, input, output, loads)
    }

    /// Removes the net, which nothing may be connected to.
    fn remove(&self) -> PyResult<()> {
        let done = self.get().remove_net(self.module, self.id);
        done.map_err(refused)
    }

    fn __len__(&self) -> usize {
        self.width() as usize
    }

    fn __getitem__(&self, py: Python<'_>, key: &Bound<'_, PyAny>) -> PyResult<Py<PyAny>> {
        let width = self.width();
        if let Ok(slice) = key.cast::<PySlice>() {
            let range = slice.indices(width as isize)?;
            let at = (0..range.slicelength as isize).map(|k| range.start + k * range.step);
            let bits: Vec<NetlistBit> = at.map(|k| self.bit(py, k as u32)).collect();
            return Ok(bits.into_pyobject(py)?.into_any().unbind());
        }
        let index: i64 = key.extract()?;
        let from_low = if index < 0 {
            index + i64::from(width)
        } else {
            index
        };
        match u32::try_from(from_low).ok().filter(|k| *k < width) {
            Some(k) => Ok(Py::new(py, self.bit(py, k))?.into_any()),
            None => Err(PyIndexError::new_err(format!(
                "net '{}' has {width} bits",
                self.name()
            ))),
        }
    }

    fn __str__(&self) -> String {
        self.name()
    }

    fn __repr__(&self) -> String {
        format!("<NetlistNet {}>", self.name())
    }
}

/// A bit of a net. `index` counts from the lowest bit. `str()` gives it with
/// the index of its declaration, as in Verilog.
#[pyclass(module = "verilox", frozen, eq, hash)]
pub struct NetlistBit {
    netlist: Py<Netlist>,
    module: ModuleId,
    id: NetId,
    #[pyo3(get)]
    index: u32,
}

impl NetlistBit {
    fn terminals(
        &self,
        py: Python<'_>,
        pick: impl Fn(Terminals) -> Vec<Terminal>,
    ) -> Vec<Endpoint> {
        let one = |terminal| Endpoint {
            netlist: self.netlist.clone_ref(py),
            module: self.module,
            terminal,
        };
        pick(self.found()).into_iter().map(one).collect()
    }

    fn found(&self) -> Terminals {
        self.get()[self.module].terminals(self.id, self.index)
    }
}

#[pymethods]
impl NetlistBit {
    /// The net.
    #[getter]
    fn net(&self, py: Python<'_>) -> NetlistNet {
        NetlistNet {
            netlist: self.netlist.clone_ref(py),
            module: self.module,
            id: self.id,
        }
    }

    /// What drives the bit.
    #[getter]
    fn drivers(&self, py: Python<'_>) -> Vec<Endpoint> {
        self.terminals(py, |t| t.drivers)
    }

    /// What reads the bit.
    #[getter]
    fn loads(&self, py: Python<'_>) -> Vec<Endpoint> {
        self.terminals(py, |t| t.loads)
    }

    /// Pins on the bit whose direction is not known, see
    /// `Netlist.set_direction`, and logic that can do both.
    #[getter]
    fn unknown(&self, py: Python<'_>) -> Vec<Endpoint> {
        self.terminals(py, |t| t.unknown)
    }

    /// Puts an instance between the bit and its loads, or only those in
    /// `loads`. Its pins `input` and `output` have one bit and are open. Gives
    /// the new net, named after the instance and its output. A port cannot
    /// move, and neither can logic that uses a net of several bits: when one is
    /// among the loads, everything else on the bit moves to the new net
    /// instead. Raises `ValueError` without `loads` when the direction of a pin
    /// on the bit is not known.
    #[pyo3(signature = (buffer, input, output, *, loads = None))]
    fn insert_buffer(
        &self,
        py: Python<'_>,
        buffer: &Bound<'_, NetlistInstance>,
        input: &str,
        output: &str,
        loads: Option<Vec<Bound<'_, Endpoint>>>,
    ) -> PyResult<NetlistNet> {
        let buffer = buffer.get();
        let elsewhere = || PyValueError::new_err("it belongs to another module");
        same(&self.netlist, &buffer.netlist)?;
        if buffer.module != self.module {
            return Err(elsewhere());
        }
        let on = self.found();
        let loads = match loads {
            Some(loads) => {
                let here = on.loads.iter().chain(&on.unknown).chain(&on.drivers);
                let here: HashSet<&Terminal> = here.collect();
                let one = |l: &Bound<'_, Endpoint>| {
                    let l = l.get();
                    same(&self.netlist, &l.netlist)?;
                    if l.module != self.module {
                        return Err(elsewhere());
                    }
                    match here.contains(&l.terminal) {
                        true => Ok(l.terminal.clone()),
                        false => Err(refused(EditError::OtherNet(l.__str__()))),
                    }
                };
                loads.iter().map(one).collect::<PyResult<Vec<_>>>()?
            }
            None => {
                if let Some(pin) = on.unknown.first() {
                    let pin = self.get()[self.module].describe(pin);
                    return Err(PyValueError::new_err(format!(
                        "the direction of '{pin}' is not known: use set_direction or loads"
                    )));
                }
                on.loads
            }
        };
        if loads.is_empty() {
            return Err(PyValueError::new_err(format!(
                "nothing reads '{}'",
                self.__str__()
            )));
        }
        let new = self
            .get()
            .insert_buffer(self.module, &loads, buffer.id, input, output);
        Ok(NetlistNet {
            netlist: self.netlist.clone_ref(py),
            module: self.module,
            id: new.map_err(refused)?,
        })
    }

    fn __str__(&self) -> String {
        self.get()[self.module].bit_name(self.id, self.index)
    }

    fn __repr__(&self) -> String {
        format!("<NetlistBit {}>", self.__str__())
    }
}

/// Something that a bit of a net is connected to. `kind` is `pin`, `port`,
/// `assign` or `logic`. `name` is that of the pin or port, `instance` the
/// instance of the pin. `bit` counts in the pin, port or side of the
/// assignment, and for logic in the net. `assign` is the index in
/// `NetlistModule.assigns`, `logic` that in `NetlistModule.logic`.
#[pyclass(name = "NetlistTerminal", module = "verilox", frozen, eq, hash)]
pub struct Endpoint {
    netlist: Py<Netlist>,
    module: ModuleId,
    terminal: Terminal,
}

#[pymethods]
impl Endpoint {
    #[getter]
    fn kind(&self) -> &'static str {
        match self.terminal {
            Terminal::Pin { .. } => "pin",
            Terminal::Port { .. } => "port",
            Terminal::Logic { .. } => "logic",
            _ => "assign",
        }
    }

    #[getter]
    fn name(&self) -> Option<String> {
        match &self.terminal {
            Terminal::Pin { pin, .. } => Some(pin.to_string()),
            Terminal::Port { name, .. } => Some(name.to_string()),
            _ => None,
        }
    }

    #[getter]
    fn instance(&self, py: Python<'_>) -> Option<NetlistInstance> {
        match self.terminal {
            Terminal::Pin { instance, .. } => Some(NetlistInstance {
                netlist: self.netlist.clone_ref(py),
                module: self.module,
                id: instance,
            }),
            _ => None,
        }
    }

    #[getter]
    fn bit(&self) -> u32 {
        match self.terminal {
            Terminal::Pin { bit, .. }
            | Terminal::Port { bit, .. }
            | Terminal::AssignTarget { bit, .. }
            | Terminal::AssignValue { bit, .. }
            | Terminal::Logic { bit, .. } => bit,
            _ => 0,
        }
    }

    #[getter]
    fn assign(&self) -> Option<usize> {
        match self.terminal {
            Terminal::AssignTarget { index, .. } | Terminal::AssignValue { index, .. } => {
                Some(index)
            }
            _ => None,
        }
    }

    #[getter]
    fn logic(&self) -> Option<usize> {
        match self.terminal {
            Terminal::Logic { index, .. } => Some(index),
            _ => None,
        }
    }

    fn __str__(&self) -> String {
        self.get()[self.module].describe(&self.terminal)
    }

    fn __repr__(&self) -> String {
        format!("<NetlistTerminal {}>", self.__str__())
    }
}

/// A pin of an instance in a netlist. `direction` is `None` when it is not
/// known. `bits` has what each bit is connected to, the lowest first: a
/// `NetlistBit`, a constant as `0`, `1`, `x` or `z`, or `None`.
#[pyclass(module = "verilox", frozen, get_all)]
pub struct NetlistPin {
    name: String,
    direction: Option<&'static str>,
    bits: Bits,
}

#[pymethods]
impl NetlistPin {
    fn __repr__(&self) -> String {
        format!("<NetlistPin {}>", self.name)
    }
}

/// An instance in a module of a netlist. Two are equal when they are the same
/// instance.
#[pyclass(module = "verilox", frozen, eq, hash)]
pub struct NetlistInstance {
    netlist: Py<Netlist>,
    module: ModuleId,
    id: InstanceId,
}

impl NetlistInstance {
    fn owner(&self, py: Python<'_>) -> NetlistModule {
        NetlistModule::new(self.netlist.clone_ref(py), self.module)
    }
}

/// A pin without its Python objects.
type RawPin = (String, Option<&'static str>, Vec<NetBit>);

fn raw(p: nl::Pin<'_>) -> RawPin {
    let direction = p.direction.map(Direction::as_str);
    (p.name.to_string(), direction, p.bits.to_vec())
}

fn pin(py: Python<'_>, owner: &NetlistModule, raw: RawPin) -> PyResult<NetlistPin> {
    let (name, direction, bits) = raw;
    Ok(NetlistPin {
        name,
        direction,
        bits: owner.bits(py, &bits)?,
    })
}

#[pymethods]
impl NetlistInstance {
    /// Name. Setting it renames the instance.
    #[getter]
    fn name(&self) -> String {
        self.get()[self.module][self.id].name.to_string()
    }

    #[setter]
    fn set_name(&self, name: &str) -> PyResult<()> {
        let done = self.get().rename_instance(self.module, self.id, name);
        done.map_err(refused)
    }

    /// The range of an array of cells that the design does not define, else
    /// `None`. The pins of an array have the bits of all elements, or those
    /// that the elements share.
    #[getter]
    fn range(&self) -> Option<(i64, i64)> {
        self.get()[self.module][self.id].range()
    }

    /// Name of the module, gate or undefined cell that it is an instance of.
    /// Setting it swaps the cell. The connections stay, so the new one needs a
    /// port of the same name and width for each connected pin.
    #[getter]
    fn cell(&self) -> String {
        let netlist = self.get();
        netlist
            .cell_name(&netlist[self.module][self.id].cell)
            .to_string()
    }

    #[setter]
    fn set_cell(&self, cell: &str) -> PyResult<()> {
        let done = self.get().set_cell(self.module, self.id, cell);
        done.map_err(refused)
    }

    /// The module of the netlist that it is an instance of, `None` for a gate
    /// and for a cell that the netlist does not define.
    #[getter]
    fn module(&self, py: Python<'_>) -> Option<NetlistModule> {
        let id = match self.get()[self.module][self.id].cell {
            Cell::Module(id) => id,
            _ => return None,
        };
        Some(NetlistModule::new(self.netlist.clone_ref(py), id))
    }

    /// The module that the instance is in.
    #[getter]
    fn parent(&self, py: Python<'_>) -> NetlistModule {
        self.owner(py)
    }

    /// Parameters with their values as Verilog text, for a cell that the
    /// netlist does not define. `$1` is the first one given by position.
    #[getter]
    fn parameters<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let list = self.get()[self.module][self.id].parameters.clone();
        let list = list.into_iter().map(|p| (p.name, Some(p.value)));
        texts(py, list.collect())
    }

    /// Attributes of the instantiation with their values as Verilog text,
    /// `None` for one without a value.
    #[getter]
    fn attributes<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let list = attributes(&self.get()[self.module][self.id].attributes);
        texts(py, list)
    }

    /// The pins, in the order of the ports of a module. A gate has the pins
    /// `0`, `1` and so on.
    #[getter]
    fn pins(&self, py: Python<'_>) -> PyResult<Vec<NetlistPin>> {
        let raw: Vec<RawPin> = self.get()[self.module][self.id].pins().map(raw).collect();
        let owner = self.owner(py);
        raw.into_iter().map(|p| pin(py, &owner, p)).collect()
    }

    /// The pin named `name`. Raises `KeyError` when there is none.
    fn pin(&self, py: Python<'_>, name: &str) -> PyResult<NetlistPin> {
        let found = self.get()[self.module][self.id].pin(name).map(raw);
        let place = || format!("instance '{}'", self.name());
        let found = found.ok_or_else(|| missing("pin", name, &place()))?;
        pin(py, &self.owner(py), found)
    }

    /// Connects a pin to a net, a bit, a constant (`0`, `1`, `"x"`, `"z"`), or
    /// a list of these with the lowest bit first, in which `None` leaves a bit
    /// open. A cell that the netlist does not define gets the pin when it has
    /// none of that name.
    fn connect(&self, py: Python<'_>, pin: &str, value: &Bound<'_, PyAny>) -> PyResult<()> {
        let bits = self.owner(py).read_bits(value)?;
        let done = self.get().connect(self.module, self.id, pin, &bits);
        done.map_err(refused)
    }

    /// Leaves a pin open.
    fn disconnect(&self, pin: &str) -> PyResult<()> {
        let done = self.get().disconnect(self.module, self.id, pin);
        done.map_err(refused)
    }

    /// Sets a parameter to a number or a value written as in Verilog, or
    /// removes it with `None`. Only cells that the netlist does not define have
    /// some.
    fn set_parameter(&self, name: &str, value: &Bound<'_, PyAny>) -> PyResult<()> {
        let value = match value.is_none() {
            true => None,
            false => Some(parameter_value(value)?),
        };
        let (module, id) = (self.module, self.id);
        let done = self.get().set_parameter(module, id, name, value.as_deref());
        done.map_err(refused)
    }

    /// Replaces the instance by what is in its module, with the name of the
    /// instance and a dot in front of each name.
    fn flatten(&self) -> PyResult<()> {
        let done = self.get().flatten_instance(self.module, self.id);
        done.map_err(refused)
    }

    /// Gives the instance a module that no other instance has, to edit it
    /// alone: its own one, or a copy.
    fn make_unique(&self, py: Python<'_>) -> PyResult<NetlistModule> {
        let id = self.get().make_unique(self.module, self.id);
        let netlist = self.netlist.clone_ref(py);
        Ok(NetlistModule::new(netlist, id.map_err(refused)?))
    }

    /// Removes the instance with its connections.
    fn remove(&self) -> PyResult<()> {
        let done = self.get().remove_instance(self.module, self.id);
        done.map_err(refused)
    }

    /// Removes the instance and connects the loads of `output` to what `input`
    /// is connected to. The function of the cell is not checked, and pins of
    /// unknown direction count as loads.
    fn remove_buffer(&self, input: &str, output: &str) -> PyResult<()> {
        let (module, id) = (self.module, self.id);
        let done = self.get().remove_buffer(module, id, input, output);
        done.map_err(refused)
    }

    fn __repr__(&self) -> String {
        format!("<NetlistInstance {} {}>", self.cell(), self.name())
    }
}
