// SPDX-License-Identifier: Apache-2.0
//! The Verilog of a netlist is the design it was made from.

use std::collections::{BTreeSet, HashMap, HashSet};

use verilox::analysis::SignalBits;
use verilox::codegen::emit_elaborated;
use verilox::elab::SignalId;
use verilox::netlist::{Cell, InstanceId, Module, ModuleId, NetBit, NetId, Netlist};
use verilox::{compile, Compiled, Sources};
use verilox_testkit::{discover, Fixture, Stage};

#[allow(clippy::unwrap_used)] // only tests call it
fn read(name: &str, text: &str, fx: &Fixture) -> Compiled {
    let mut sources = Sources::default();
    sources.texts.push((name.to_string(), text.to_string()));
    sources.tops = fx.directives.top.clone().into_iter().collect();
    sources.blackbox_unknown = fx.directives.blackbox;
    compile(&sources).unwrap()
}

/// What each bit of each signal depends on, by path and bit.
fn dataflow(c: &Compiled) -> Vec<String> {
    let df = c.dataflow();
    let mut out = Vec::new();
    for (id, inst) in c.design.instances() {
        for (k, s) in inst.signals.iter().enumerate() {
            let signal = SignalId::new(id, k);
            for bit in 0..s.ty.width().min(64) {
                let cone = df.fan_in_bits(SignalBits::new(signal, bit, 1), &BTreeSet::new());
                let mut ends = Vec::new();
                for b in &cone.bits {
                    let inst = &c.design[b.signal.instance()];
                    let name = &inst.signals[b.signal.index()].name;
                    ends.push(format!("{}.{name} {}+{}", inst.path, b.lsb, b.width));
                }
                ends.sort();
                out.push(format!(
                    "{}.{} {bit}: {}",
                    inst.path,
                    s.name,
                    ends.join(", ")
                ));
            }
        }
    }
    out.sort();
    out
}

/// A bit and what it depends on.
fn split(line: &str) -> (&str, &str) {
    line.split_once(": ").unwrap_or((line, ""))
}

/// The line without the bit among what it depends on, as for an `inout` port
/// that a net below is joined with.
fn without_itself(line: &str) -> String {
    let (bit, cone) = split(line);
    let own = format!("{bit}+1");
    let others: Vec<&str> = cone.split(", ").filter(|end| **end != own).collect();
    format!("{bit}: {}", others.join(", "))
}

fn errors(c: &Compiled) -> Vec<String> {
    let errors = c.diagnostics.iter();
    let errors = errors.filter(|d| d.severity() == verilox::diag::Severity::Error);
    errors.map(|d| d.render(&c.db)).collect()
}

/// Every connection is listed by its net, and nothing else is.
#[allow(clippy::unwrap_used)] // only tests call it
fn check_connections(n: &Netlist, m: &Module) {
    let mut from_pins = Vec::new();
    for (id, i) in m.instances() {
        assert_eq!(m.instance(&i.name), Some(id));
        for p in i.pins() {
            if let Cell::Module(cell) = i.cell {
                let port = n[cell].port(p.name).unwrap();
                assert_eq!(port.width as usize, p.bits.len(), "{}.{}", i.name, p.name);
                assert_eq!(Some(port.direction), p.direction);
            }
            for (bit, b) in (0..).zip(p.bits) {
                if let NetBit::Net(net, net_bit) = *b {
                    assert!(net_bit < m[net].width);
                    from_pins.push((net, id, p.name, bit, net_bit));
                }
            }
        }
    }
    let mut from_nets = Vec::new();
    for (net, n) in m.nets() {
        assert_eq!(m.net(&n.name), Some(net));
        let connections = m.connections(net);
        from_nets.extend(connections.map(|c| (net, c.instance, c.pin, c.bit, c.net_bit)));
    }
    from_pins.sort();
    from_nets.sort();
    assert_eq!(from_pins, from_nets);
}

#[test]
fn fixtures_come_back_the_same() {
    let mut problems = Vec::new();
    let (mut structures, mut texts) = (0, 0);
    for stage in [Stage::Codegen, Stage::Elab, Stage::Dataflow] {
        let (fixtures, errors_found) = discover(stage);
        assert!(errors_found.is_empty(), "{errors_found:?}");
        for fx in &fixtures {
            let first = read(&fx.name, &fx.source, fx);
            let Ok(n) = first.netlist() else { continue };
            for (_, m) in n.modules() {
                check_connections(&n, m);
                match m.is_text() {
                    true => texts += 1,
                    false => structures += 1,
                }
            }
            if !n.diagnostics.is_empty() || n.modules().all(|(_, m)| m.is_text()) {
                continue;
            }
            let text = n.verilog();
            let again = read("netlist.sv", &text, fx);
            let found = errors(&again);
            if !found.is_empty() {
                problems.push(format!("{}: {}\n{text}", fx.name, found.join("; ")));
                continue;
            }
            let after = dataflow(&again);
            let after: HashMap<&str, &str> = after.iter().map(|l| split(l)).collect();
            let before = dataflow(&first);
            // A variable of a block gets another name when its text is read
            // again.
            let elaborated = emit_elaborated(&first.design, &first.library());
            let elaborated = dataflow(&read("elaborated.sv", &elaborated.text, fx));
            let elaborated: HashMap<&str, &str> = elaborated.iter().map(|l| split(l)).collect();
            for (bit, cone) in before.iter().map(|l| split(l)) {
                let found = after.get(bit).copied();
                if found != Some(cone) && found != elaborated.get(bit).copied() {
                    let name = &fx.name;
                    problems.push(format!("{name}:\n- {bit}: {cone}\n+ {found:?}"));
                }
            }
            // Where a module stays text, its text is written again.
            if n.modules().all(|(_, m)| !m.is_text()) {
                let twice = again.netlist().unwrap().verilog();
                // Without paths and parameters in it, the text can be shorter.
                let last = read("again.sv", &twice, fx).netlist().unwrap().verilog();
                // A static variable of a block gets another number each time.
                if twice != text && last != twice && !twice.contains("#2 ") {
                    problems.push(format!("{}: written\n{twice}\nthen\n{last}", fx.name));
                }
            }
        }
    }
    println!("{structures} modules as structures, {texts} as text");
    assert!(
        problems.is_empty(),
        "{} differ\n{}",
        problems.len(),
        problems.join("\n\n")
    );
}

/// Puts a buffer on each bit that something is known to read. The second list
/// has the new nets with the nets of one bit that they divide.
#[allow(clippy::unwrap_used)] // only tests call it
fn buffer_all(n: &mut Netlist) -> (Vec<(ModuleId, InstanceId)>, HashMap<String, String>) {
    let (mut added, mut names) = (Vec::new(), HashMap::new());
    let modules: Vec<ModuleId> = n.modules().map(|(id, _)| id).collect();
    for m in modules {
        let nets: Vec<_> = n[m].nets().map(|(id, net)| (id, net.width)).collect();
        for (net, width) in nets {
            for bit in 0..width.min(64) {
                let on = n[m].terminals(net, bit);
                let loads = on.loads.into_iter();
                let loads: Vec<_> = loads.filter(|l| !on.drivers.contains(l)).collect();
                if loads.is_empty() || on.drivers.is_empty() {
                    continue;
                }
                let name = format!("buffer_{}", added.len());
                let id = n.add_instance(m, "buf", &name).unwrap();
                match n.insert_buffer(m, &loads, id, "1", "0") {
                    Ok(new) => {
                        added.push((m, id));
                        if width == 1 {
                            let name = |net: NetId| n[m][net].name.to_string();
                            names.insert(name(new), name(net));
                        }
                    }
                    Err(_) => n.remove_instance(m, id).unwrap(),
                }
            }
        }
    }
    (added, names)
}

/// The line with the net that a buffer divides in place of the new one. The
/// register at an output is on the new one.
fn undivided(line: &str, names: &HashMap<String, String>) -> String {
    let word = |w: &str| {
        let (path, name) = w.rsplit_once('.').unwrap_or(("", w));
        match names.get(name) {
            Some(old) => format!("{path}.{old}"),
            None => w.to_string(),
        }
    };
    let named: Vec<String> = line.split(' ').map(word).collect();
    let named = named.join(" ");
    let (bit, cone) = split(&named);
    let mut cone: Vec<&str> = cone.split(", ").collect();
    cone.sort_unstable();
    format!("{bit}: {}", cone.join(", "))
}

#[test]
fn buffers_do_not_change_a_design() {
    let mut count = 0;
    for stage in [Stage::Codegen, Stage::Elab, Stage::Dataflow] {
        for fx in &discover(stage).0 {
            let Ok(mut n) = read(&fx.name, &fx.source, fx).netlist() else {
                continue;
            };
            if !n.diagnostics.is_empty() {
                continue;
            }
            let text = n.verilog();
            let (added, names) = buffer_all(&mut n);
            if added.is_empty() {
                continue;
            }
            count += added.len();
            let buffered = n.verilog();
            let after = read("buffered.sv", &buffered, fx);
            assert!(
                errors(&after).is_empty(),
                "{}: {:?}\n{buffered}",
                fx.name,
                errors(&after)
            );
            let undefined =
                |(_, i): (_, &verilox::netlist::Instance)| matches!(i.cell, Cell::Undefined(_));
            if !n.modules().any(|(_, m)| m.instances().any(undefined)) {
                let after = dataflow(&after);
                let moved = after.iter().map(|l| undivided(l, &names));
                let mut after: HashSet<String> = moved.collect();
                after.extend(dataflow(&read("buffered.sv", &buffered, fx)));
                for line in dataflow(&read("netlist.sv", &text, fx)) {
                    assert!(after.contains(&line), "{}: {line}\n{buffered}", fx.name);
                }
            }
            for (m, id) in added.into_iter().rev() {
                assert_eq!(n.remove_buffer(m, id, "1", "0"), Ok(()), "{}", fx.name);
            }
            assert_eq!(n.verilog(), text, "{}", fx.name);
        }
    }
    println!("{count} buffers");
    assert!(count > 100);
}

#[test]
#[allow(clippy::unwrap_used)] // test code
fn flat_and_unique_designs_have_the_same_dataflow() {
    let (mut inlined, mut copied) = (0, 0);
    for stage in [Stage::Codegen, Stage::Elab, Stage::Dataflow] {
        for fx in &discover(stage).0 {
            let Ok(n) = read(&fx.name, &fx.source, fx).netlist() else {
                continue;
            };
            if !n.diagnostics.is_empty() {
                continue;
            }
            let before = dataflow(&read("netlist.sv", &n.verilog(), fx));
            let tops: Vec<ModuleId> = n.tops();
            let mut unique = n.clone();
            let mut flat = n.clone();
            for &top in tops.iter().filter(|&&t| !n[t].is_text()) {
                copied += usize::from(unique.uniquify(top).is_ok());
                let old = n[top].instances().count();
                if flat.flatten(top).is_ok() {
                    inlined += usize::from(flat[top].instances().count() != old);
                }
            }
            flat.keep_only(&tops).unwrap();
            for (_, m) in unique.modules() {
                check_connections(&unique, m);
            }
            for (_, m) in flat.modules() {
                check_connections(&flat, m);
            }
            let after = read("unique.sv", &unique.verilog(), fx);
            assert!(
                errors(&after).is_empty(),
                "{}\n{}",
                fx.name,
                unique.verilog()
            );
            assert_eq!(dataflow(&after), before, "{}", fx.name);
            let text = flat.verilog();
            let after = read("flat.sv", &text, fx);
            let found = errors(&after);
            assert!(found.is_empty(), "{}: {found:?}\n{text}", fx.name);
            let undefined = |c: &Cell| matches!(c, Cell::Undefined(_));
            if flat
                .modules()
                .any(|(_, m)| m.instances().any(|(_, i)| undefined(&i.cell)))
            {
                continue;
            }
            let before: HashSet<String> = before.iter().map(|l| without_itself(l)).collect();
            // Where a port was, its net has only the bits that nothing else holds.
            let ports = n.modules().flat_map(|(_, m)| m.ports());
            let ports: HashSet<&str> = ports.map(|p| &*p.name).collect();
            let was_port = |line: &&String| {
                let path = line.split(' ').next().unwrap();
                path.matches('.').count() > 1 && ports.contains(path.rsplit('.').next().unwrap())
            };
            for line in dataflow(&after).iter().filter(|l| !was_port(l)) {
                let line = without_itself(line);
                assert!(before.contains(&line), "{}: {line}\n{text}", fx.name);
            }
        }
    }
    println!("{inlined} designs flattened, {copied} made unique");
    assert!(inlined > 20 && copied > 20);
}
