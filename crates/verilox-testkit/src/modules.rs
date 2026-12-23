// SPDX-License-Identifier: Apache-2.0
//! Compares a design that is not expanded with the expanded one.

use std::collections::BTreeSet;

use verilox_diag::Severity;
use verilox_elab::{elaborate, Design, Direction, Instance, InstanceId, InstanceKind, Options};
use verilox_hir::Library;

use crate::invariants::first_difference;

/// A design with its instances by number, as their IDs print.
struct Side<'a> {
    design: &'a Design,
    ids: Vec<InstanceId>,
}

impl Side<'_> {
    fn new(design: &Design) -> Side<'_> {
        let ids = design.instances().map(|(id, _)| id).collect();
        Side { design, ids }
    }

    /// `text` with IDs as seen from instance `top`: instances below it by
    /// path, others by definition.
    fn named(&self, top: InstanceId, text: &str) -> String {
        let mut parts = text.split("InstanceId(");
        let mut out = parts.next().unwrap_or_default().to_string();
        let above = format!("{}.", self.design[top].path);
        for part in parts {
            let (number, rest) = part.split_once(')').unwrap_or((part, ""));
            let id = number.parse().ok().and_then(|n: usize| self.ids.get(n));
            match id.map(|&id| &self.design[id]) {
                Some(i) if i.path == self.design[top].path => out.push_str("<self>"),
                Some(i) => match i.path.strip_prefix(&above) {
                    Some(below) => out.push_str(&format!("<{below}>")),
                    None => out.push_str(&format!("<above {}>", i.definition)),
                },
                None => out.push_str("<unknown>"),
            }
            out.push_str(rest);
        }
        out
    }
}

/// Compares instance `a` of the expanded design and what is below it with
/// module `b` of the other.
fn compare(full: &Side, a: InstanceId, modules: &Side, b: InstanceId) -> Result<(), String> {
    let (x, y) = (&full.design[a], &modules.design[b]);
    let what = |part: &str| format!("{} and {}: {part}", x.path, y.path);
    let check = |x: String, y: String, part: &str| {
        if x == y {
            Ok(())
        } else {
            Err(format!("{}\n{}", what(part), first_difference(&x, &y)))
        }
    };
    let lists = |i: &Instance| {
        format!(
            "{} {:?} {:#?} {:#?} {:#?} {:#?} {:#?}",
            i.definition, i.kind, i.params, i.ports, i.scopes, i.signals, i.modports
        )
    };
    check(lists(x), lists(y), "lists")?;
    let unbound = x.ports.iter().any(|p| p.direction == Direction::Interface);
    check(
        x.processes.len().to_string(),
        y.processes.len().to_string(),
        "process count",
    )?;
    for (p, q) in x.processes.iter().zip(&y.processes).filter(|_| !unbound) {
        let p = full.named(a, &format!("{p:#?}"));
        check(p, modules.named(b, &format!("{q:#?}")), "process")?;
    }
    check(
        x.children.len().to_string(),
        y.children.len().to_string(),
        "child count",
    )?;
    for (&c, &d) in x.children.iter().zip(&y.children) {
        let (i, j) = (&full.design[c], &modules.design[d]);
        let head = |i: &Instance| format!("{} {} {:?} {:?}", i.name, i.definition, i.kind, i.span);
        check(head(i), head(j), "child")?;
        if !unbound {
            let p = full.named(a, &format!("{:#?}", i.connections));
            let q = modules.named(b, &format!("{:#?}", j.connections));
            check(p, q, "connections")?;
        }
        if i.kind != InstanceKind::Blackbox {
            let own = (j.kind == InstanceKind::Interface).then_some(d);
            let Some(module) = j.module.or(own) else {
                return Err(what("instance without a module"));
            };
            check(lists(i), lists(j), "lists of an instance")?;
            compare(full, c, modules, module)?;
        }
    }
    Ok(())
}

fn messages(design: &Design) -> BTreeSet<(String, u32)> {
    let diags = design.diagnostics.iter();
    diags
        .map(|d| (d.code.as_str().to_string(), d.span.start))
        .collect()
}

/// Elaborates with and without expanding instances; both must hold the same.
/// Returns the design that is not expanded.
pub fn modules_match(lib: &Library, options: &Options) -> Result<Design, String> {
    let mut options = options.clone();
    options.expand = true;
    let full = elaborate(lib, &options);
    options.expand = false;
    let modules = elaborate(lib, &options);
    if messages(&full) != messages(&modules) {
        return Err(format!(
            "{:#?}\n{:#?}",
            full.diagnostics, modules.diagnostics
        ));
    }
    if full
        .diagnostics
        .iter()
        .any(|d| d.severity() == Severity::Error)
    {
        return Ok(modules);
    }
    for (&a, &b) in full.tops.iter().zip(&modules.tops) {
        compare(&Side::new(&full), a, &Side::new(&modules), b)?;
    }
    let (x, y) = (
        verilox_codegen::emit_elaborated(&full, lib).text,
        verilox_codegen::emit_elaborated(&modules, lib).text,
    );
    if x != y {
        return Err(format!(
            "elaborated Verilog\n{}\n{x}\n{y}",
            first_difference(&x, &y)
        ));
    }
    let (x, y) = (
        verilox_codegen::emit_rtlil(&full),
        verilox_codegen::emit_rtlil(&modules),
    );
    if x.diagnostics.is_empty() && y.diagnostics.is_empty() && x.text != y.text {
        return Err(format!("RTLIL\n{}", first_difference(&x.text, &y.text)));
    }
    Ok(modules)
}
