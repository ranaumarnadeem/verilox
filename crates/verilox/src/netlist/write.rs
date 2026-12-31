// SPDX-License-Identifier: Apache-2.0
//! The Verilog of a netlist.

use std::fmt::Write;

use verilox_codegen::internal::closed_ident as name;
use verilox_elab::Direction;

use super::logic::Piece;
use super::{Attribute, Cell, Instance, Module, Net, NetBit, NetId, Netlist};

pub(super) fn verilog(netlist: &Netlist) -> String {
    let mut out = netlist.shared.clone();
    for (_, m) in netlist.modules.iter() {
        if !out.is_empty() {
            out.push('\n');
        }
        match &m.text {
            Some(text) => out.push_str(&text.verilog),
            None => module(&mut out, netlist, m),
        }
    }
    out
}

fn attributes(out: &mut String, list: &[Attribute], indent: &str) {
    if list.is_empty() {
        return;
    }
    let one = |a: &Attribute| match &a.value {
        Some(v) => format!("{}= {v}", padded(&a.name)),
        None => name(&a.name),
    };
    let list: Vec<String> = list.iter().map(one).collect();
    let _ = writeln!(out, "{indent}(* {} *)", list.join(", "));
}

fn padded(n: &str) -> String {
    let mut text = name(n);
    if !text.ends_with(' ') {
        text.push(' ');
    }
    text
}

/// Type and name of a declaration, with the value of a variable. For a port the
/// direction is in front.
fn declared(m: &Module, net: &Net, port: Option<Direction>) -> String {
    let sign = if net.signed { "signed " } else { "" };
    let range = net.range.map(|(l, r)| format!("[{l}:{r}] "));
    let plain = format!("{sign}{}", range.unwrap_or_default());
    let wire = if port.is_some() { "" } else { "wire " };
    let Some(d) = &net.declared else {
        return format!("{wire}{plain}{}", name(&net.name));
    };
    let wired = d.wired.map(|or| if or { "wor " } else { "wand " });
    // An input is a net without the keyword, and LRM 6.7.1 takes it only with a
    // type of four states.
    let is_output = port.is_none_or(|d| d == Direction::Out);
    let typed = d.ty.as_ref().map(|ty| match is_output && ty.is_four_state {
        true => "wire ",
        false => "",
    });
    let kind = match d.variable {
        Some(_) => "",
        None => wired.or(typed).unwrap_or(wire),
    };
    let (ty, after) = match &d.ty {
        Some(ty) => (
            format!("{} ", m.text_of(&ty.text).trim_end()),
            ty.after.as_str(),
        ),
        None => {
            let keyword = d.variable.map(|k| format!("{k} "));
            (format!("{}{plain}", keyword.unwrap_or_default()), "")
        }
    };
    let mut text = format!("{kind}{ty}{}", name(&net.name));
    let mut push = |part: &str| {
        if !part.is_empty() {
            if !text.ends_with(' ') {
                text.push(' ');
            }
            text.push_str(part);
        }
    };
    push(after);
    push(&m.text_of(&d.initial));
    text
}

fn pieces(out: &mut String, m: &Module, list: &[Piece]) {
    for piece in list {
        out.push_str(&m.text_of(&piece.parts));
    }
}

fn module(out: &mut String, netlist: &Netlist, m: &Module) {
    attributes(out, &m.attributes, "");
    let _ = write!(out, "module {}(", name(&m.name));
    let mut is_port = vec![false; m.nets.items.len()];
    for (k, port) in m.ports.iter().enumerate() {
        let Some(net) = port.net else { continue };
        is_port[net.index()] = true;
        out.push_str(if k > 0 { ",\n" } else { "\n" });
        let net = &m[net];
        attributes(out, &net.attributes, "  ");
        let direction = port.direction;
        let text = declared(m, net, Some(direction));
        let _ = write!(out, "  {} {text}", direction.as_str());
    }
    out.push_str(if m.ports.is_empty() { ");\n" } else { "\n);\n" });
    pieces(out, m, &m.logic.head);
    for (_, net) in m.nets.iter().filter(|(k, _)| !is_port[*k]) {
        attributes(out, &net.attributes, "  ");
        let _ = writeln!(out, "  {};", declared(m, net, None));
    }
    let mut unused = Unused::new(m);
    let mut body = String::new();
    for a in &m.assigns {
        if !a.target.is_empty() {
            let (target, value) = match object(m, &a.target).zip(object(m, &a.value)) {
                // An unpacked array is assigned as a whole.
                Some((t, v)) if t.ty() == v.ty() || t.dims().1 > 0 => {
                    (name(&t.name), name(&v.name))
                }
                _ => (driven(m, &a.target, bits(m, &a.target)), bits(m, &a.value)),
            };
            let _ = writeln!(body, "  assign {} = {value};", target.trim_end());
        }
    }
    for (_, i) in m.instances.iter() {
        instance(&mut body, netlist, m, i, &mut unused);
    }
    out.push_str(&unused.declarations);
    pieces(out, m, &m.logic.declarations);
    out.push_str(&body);
    pieces(out, m, &m.logic.items);
    out.push_str("endmodule\n");
}

/// The net that `bits` are all of, when it has a type of its own.
fn object<'m>(m: &'m Module, bits: &[NetBit]) -> Option<&'m Net> {
    let Some(NetBit::Net(net, _)) = bits.first() else {
        return None;
    };
    let net = &m[*net];
    let whole = bits.len() == net.width as usize && bits.chunk_by(follows).count() == 1;
    net.ty().filter(|ty| whole && !ty.is_vector).map(|_| net)
}

/// The text of what is driven by bits. Only in a concatenation can those be
/// assigned to an enum (LRM 6.19.3).
fn driven(m: &Module, bits: &[NetBit], text: String) -> String {
    let is_enum = |b: &NetBit| match b {
        NetBit::Net(net, _) => m[*net].ty().is_some_and(|ty| ty.is_enum),
        _ => false,
    };
    match bits.iter().any(is_enum) && !text.starts_with('{') {
        true => format!("{{{text}}}"),
        false => text,
    }
}

/// Wires for the open bits between connected ones.
struct Unused<'a> {
    module: &'a Module,
    count: usize,
    declarations: String,
}

impl<'a> Unused<'a> {
    fn new(module: &'a Module) -> Unused<'a> {
        Unused {
            module,
            count: 0,
            declarations: String::new(),
        }
    }

    fn wire(&mut self, width: usize) -> String {
        loop {
            self.count += 1;
            let name = format!("open_{}", self.count);
            if !self.module.is_taken(&name) {
                let _ = writeln!(self.declarations, "  wire [{}:0] {name};", width - 1);
                return name;
            }
        }
    }
}

fn instance(out: &mut String, netlist: &Netlist, m: &Module, i: &Instance, unused: &mut Unused) {
    attributes(out, &i.attributes, "  ");
    let cell = netlist.cell_name(&i.cell);
    let gate = matches!(i.cell, Cell::Gate(_));
    let kind = if gate {
        format!("{cell} ")
    } else {
        padded(cell)
    };
    let _ = write!(out, "  {kind}");
    if !i.parameters.is_empty() {
        let one = |p: &super::Parameter| match p.name.starts_with('$') {
            true => p.value.clone(),
            false => format!(".{}({})", name(&p.name), p.value),
        };
        let list: Vec<String> = i.parameters.iter().map(one).collect();
        let _ = write!(out, "#({}) ", list.join(", "));
    }
    let _ = write!(out, "{}", name(&i.name));
    if let Some((left, right)) = i.range() {
        let gap = if out.ends_with(' ') { "" } else { " " };
        let _ = write!(out, "{gap}[{left}:{right}] ");
    }
    out.push('(');
    let unknown = matches!(i.cell, Cell::Undefined(_));
    let by_position = gate || unknown && (0..).zip(i.pins()).all(|(k, p)| p.name.parse() == Ok(k));
    for (k, pin) in i.pins().enumerate() {
        let port = match i.cell {
            Cell::Module(cell) => netlist[cell].port(pin.name),
            _ => None,
        };
        // A port with a type of its own takes a net of the type.
        let net = object(m, pin.bits).filter(|_| port.is_some_and(|p| !p.is_vector));
        let value = match (net, pin.direction) {
            (Some(net), _) => name(&net.name),
            (None, Some(Direction::In)) if gate => bits(m, pin.bits),
            (None, Some(Direction::In) | None) => input(m, pin.bits),
            // A gate has no open terminals (LRM 28.3).
            _ if gate && pin.bits.iter().all(is_open) => unused.wire(1),
            _ => driven(m, pin.bits, output(m, pin.bits, unused)),
        };
        if by_position {
            let _ = write!(out, "{}{value}", if k > 0 { ", " } else { "" });
        } else {
            let start = if k > 0 { ",\n" } else { "\n" };
            let _ = write!(out, "{start}    .{}({value})", name(pin.name));
        }
    }
    let wrapped = !by_position && !i.pins.is_empty();
    out.push_str(if wrapped { "\n  );\n" } else { ");\n" });
}

fn is_open(b: &NetBit) -> bool {
    matches!(b, NetBit::Open)
}

/// What an input is connected to: its open bits float.
fn input(m: &Module, list: &[NetBit]) -> String {
    match list.iter().all(is_open) {
        true => String::new(),
        false => bits(m, list),
    }
}

/// What an output drives. The open bits above the others are left out.
fn output(m: &Module, list: &[NetBit], unused: &mut Unused) -> String {
    let used = list.iter().rposition(|b| !is_open(b)).map_or(0, |k| k + 1);
    let mut parts = Vec::new();
    for run in list[..used].chunk_by(|a, b| is_open(a) == is_open(b)) {
        match is_open(&run[0]) {
            true => parts.push(unused.wire(run.len())),
            false => runs(m, run, &mut parts),
        }
    }
    joined(parts)
}

/// The bits as an expression, the open ones as z.
pub(super) fn bits(m: &Module, list: &[NetBit]) -> String {
    let mut parts = Vec::new();
    runs(m, list, &mut parts);
    joined(parts)
}

/// `parts` in one expression, the lowest first.
fn joined(mut parts: Vec<String>) -> String {
    if parts.len() == 1 {
        return parts.remove(0);
    }
    parts.reverse();
    match parts.is_empty() {
        true => String::new(),
        false => format!("{{{}}}", parts.join(", ")),
    }
}

/// Whether `b` follows `a` in one part select or constant.
fn follows(a: &NetBit, b: &NetBit) -> bool {
    match (a, b) {
        (NetBit::Net(m, i), NetBit::Net(n, j)) => m == n && i.checked_add(1) == Some(*j),
        (NetBit::Net(..), _) | (_, NetBit::Net(..)) => false,
        _ => true,
    }
}

fn runs(m: &Module, list: &[NetBit], parts: &mut Vec<String>) {
    for run in list.chunk_by(follows) {
        if let [NetBit::Net(net, low), ..] = run {
            m[*net].select(*low, run.len() as u32, parts);
            continue;
        }
        let digit = |b: &NetBit| match b {
            NetBit::Const(bit) => bit.to_char(),
            _ => 'z',
        };
        let digits: String = run.iter().rev().map(digit).collect();
        parts.push(format!("{}'b{digits}", run.len()));
    }
}

impl Net {
    /// The dimensions down to a bit and how many of them are unpacked.
    fn dims(&self) -> (&[(i64, i64)], usize) {
        match self.ty() {
            Some(ty) => (&ty.dims, ty.unpacked),
            None => (self.range.as_slice(), 0),
        }
    }

    /// The text of `width` bits from `low` on, the lowest part first.
    fn select(&self, low: u32, width: u32, parts: &mut Vec<String>) {
        let name = name(&self.name);
        let (dims, unpacked) = self.dims();
        if width >= self.width && unpacked == 0 {
            return parts.push(name);
        }
        select(name, dims, unpacked, (low, low + width), parts);
    }
}

/// The bits `low..end` of what `prefix` names, which has the dimensions
/// `dims`, the first `unpacked` ones unpacked.
fn select(
    prefix: String,
    dims: &[(i64, i64)],
    unpacked: usize,
    (low, end): (u32, u32),
    parts: &mut Vec<String>,
) {
    let Some((&range, inner)) = dims.split_first() else {
        return parts.push(prefix);
    };
    let size = |(l, r): &(i64, i64)| u32::try_from(l.abs_diff(*r) + 1).unwrap_or(u32::MAX);
    let element = inner.iter().map(size).fold(1, u32::saturating_mul).max(1);
    let whole = low.is_multiple_of(element) && end.is_multiple_of(element);
    let (first, last) = (low / element, (end - 1) / element);
    if whole && first < last && unpacked == 0 {
        let (left, right) = (index(range, last), index(range, first));
        return parts.push(format!("{prefix}[{left}:{right}]"));
    }
    for k in first..=last {
        let prefix = format!("{prefix}[{}]", index(range, k));
        let start = k * element;
        let bits = (low.max(start) - start, end.min(start + element) - start);
        match bits == (0, element) {
            true => parts.push(prefix),
            false => select(prefix, inner, unpacked.saturating_sub(1), bits, parts),
        }
    }
}

/// The index that `range` gives the bit at `bit`, counted from the lowest.
fn index((left, right): (i64, i64), bit: u32) -> i64 {
    match left >= right {
        true => right.saturating_add(bit.into()),
        false => right.saturating_sub(bit.into()),
    }
}

impl Netlist {
    /// The name of what an instance is one of.
    #[doc(hidden)]
    pub fn cell_name<'a>(&'a self, cell: &'a Cell) -> &'a str {
        match cell {
            Cell::Module(id) => &self[*id].name,
            Cell::Undefined(name) => name,
            Cell::Gate(gate) => gate.as_str(),
        }
    }
}

impl Module {
    /// A bit of a net with the index of its declaration.
    #[doc(hidden)]
    pub fn bit_name(&self, net: NetId, bit: u32) -> String {
        let net = &self[net];
        let (dims, unpacked) = net.dims();
        let mut parts = Vec::new();
        select(
            net.name.to_string(),
            dims,
            unpacked,
            (bit, bit + 1),
            &mut parts,
        );
        parts.pop().unwrap_or_default()
    }
}
