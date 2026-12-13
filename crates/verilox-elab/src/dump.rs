// SPDX-License-Identifier: Apache-2.0
use std::collections::BTreeMap;
use std::fmt::Write;

use serde_json::{json, Map, Value as Json};

use crate::{Design, Direction, Instance, InstanceKind, ParamValue, SignalKind};

fn kind_name(k: InstanceKind) -> &'static str {
    match k {
        InstanceKind::Module => "module",
        InstanceKind::Interface => "interface",
        InstanceKind::Blackbox => "blackbox",
    }
}

fn param_text(v: &ParamValue) -> String {
    match v {
        ParamValue::Value(v, _) => v.display(),
        ParamValue::Type(t) => format!("type {}", t.display()),
    }
}

fn dir_short(d: Direction) -> &'static str {
    match d {
        Direction::In => "input",
        Direction::Out => "output",
        Direction::InOut => "inout",
        Direction::Ref => "ref",
        Direction::Interface => "interface",
    }
}

fn instance_text(out: &mut String, inst: &Instance) {
    let _ = writeln!(
        out,
        "{} ({} {})",
        inst.path,
        kind_name(inst.kind),
        inst.definition
    );
    for p in &inst.params {
        let local = if p.local { "localparam" } else { "param" };
        let _ = writeln!(out, "  {local} {} = {}", p.name, param_text(&p.value));
    }
    for p in &inst.ports {
        match &p.ty {
            Some(t) => {
                let _ = writeln!(
                    out,
                    "  port {} {}: {}",
                    dir_short(p.direction),
                    p.name,
                    t.display()
                );
            }
            None => {
                let _ = writeln!(out, "  port {} {}", dir_short(p.direction), p.name);
            }
        }
    }
    for m in &inst.modports {
        let members: Vec<String> = m
            .members
            .iter()
            .map(|(n, d)| format!("{} {n}", dir_short(*d)))
            .collect();
        let _ = writeln!(out, "  modport {}: {}", m.name, members.join(", "));
    }
    for s in &inst.scopes {
        let _ = writeln!(out, "  scope {}", s.name);
    }
    for s in &inst.signals {
        let kind = match s.kind {
            SignalKind::Net => "net",
            SignalKind::Var => "var",
        };
        let mut line = format!(
            "  {kind} {}: {} width {}",
            s.name,
            s.ty.display(),
            s.ty.width()
        );
        if s.ty.signed {
            line.push_str(" signed");
        }
        let sizes = s.ty.unpacked_sizes();
        if !sizes.is_empty() {
            let dims: Vec<String> = sizes.iter().map(|n| n.to_string()).collect();
            let _ = write!(line, " unpacked [{}]", dims.join(", "));
        }
        if s.implicit {
            line.push_str(" implicit");
        }
        let _ = writeln!(out, "{line}");
    }
}

/// Readable dump of the hierarchy: instances depth first, then the number
/// of instances of each specialization.
pub fn to_text(design: &Design) -> String {
    let mut out = String::new();
    let order = design.preorder();
    for &id in &order {
        instance_text(&mut out, &design.instances[id]);
    }
    let mut specs: Vec<(String, usize)> = Vec::new();
    for &id in &order {
        let inst = &design.instances[id];
        if inst.kind == InstanceKind::Blackbox {
            continue;
        }
        let key = inst.specialization();
        match specs.iter_mut().find(|(k, _)| *k == key) {
            Some((_, n)) => *n += 1,
            None => specs.push((key, 1)),
        }
    }
    if !specs.is_empty() {
        out.push_str("-- specializations --\n");
        for (k, n) in specs {
            let _ = writeln!(out, "{k}: {n}");
        }
    }
    out
}

/// The hierarchy as JSON in the schema of the slang references
/// (`tests/reference/README.md`).
pub fn to_json(design: &Design) -> String {
    let mut insts: Vec<&Instance> = design.instances.iter().map(|(_, i)| i).collect();
    insts.sort_by(|a, b| a.path.cmp(&b.path));
    let instances: Vec<Json> = insts
        .into_iter()
        .map(|inst| {
            let mut obj = Map::new();
            obj.insert("path".into(), json!(inst.path));
            obj.insert("definition".into(), json!(inst.definition));
            obj.insert("kind".into(), json!(kind_name(inst.kind)));
            if inst.kind == InstanceKind::Blackbox {
                return Json::Object(obj);
            }
            let params: BTreeMap<&str, String> = inst
                .params
                .iter()
                .map(|p| (p.name.as_str(), param_text(&p.value)))
                .collect();
            obj.insert("params".into(), json!(params));
            let mut ports: Vec<_> = inst.ports.iter().collect();
            ports.sort_by(|a, b| a.name.cmp(&b.name));
            obj.insert(
                "ports".into(),
                Json::Array(
                    ports
                        .iter()
                        .map(|p| json!({"name": p.name, "direction": p.direction.as_str()}))
                        .collect(),
                ),
            );
            let mut scopes: Vec<&str> = inst.scopes.iter().map(|s| s.name.as_str()).collect();
            scopes.sort_unstable();
            obj.insert("scopes".into(), json!(scopes));
            let mut signals: Vec<_> = inst.signals.iter().collect();
            signals.sort_by(|a, b| a.name.cmp(&b.name));
            obj.insert(
                "signals".into(),
                Json::Array(
                    signals
                        .iter()
                        .map(|s| {
                            let mut o = Map::new();
                            o.insert("name".into(), json!(s.name));
                            o.insert(
                                "kind".into(),
                                json!(match s.kind {
                                    SignalKind::Net => "net",
                                    SignalKind::Var => "var",
                                }),
                            );
                            o.insert("type".into(), json!(s.ty.display()));
                            o.insert("width".into(), json!(s.ty.width()));
                            o.insert("signed".into(), json!(s.ty.signed));
                            let sizes = s.ty.unpacked_sizes();
                            if !sizes.is_empty() {
                                o.insert("unpacked".into(), json!(sizes));
                            }
                            Json::Object(o)
                        })
                        .collect(),
                ),
            );
            Json::Object(obj)
        })
        .collect();
    let tops: Vec<&str> = design
        .tops
        .iter()
        .map(|&id| design.instances[id].path.as_str())
        .collect();
    let doc = json!({
        "schema": 1,
        "tops": tops,
        "instances": instances,
    });
    let mut text = serde_json::to_string_pretty(&doc).unwrap_or_default();
    text.push('\n');
    text
}
