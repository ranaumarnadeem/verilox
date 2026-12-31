// SPDX-License-Identifier: Apache-2.0
//! Renames every name of the fixtures and adds and removes ports: an
//! accepted rename must give the same design under the new name.

#![allow(clippy::expect_used)] // every function here is test code

use std::collections::BTreeSet;

use verilox::diag::Severity;
use verilox::elab::Direction;
use verilox::hir::DefKind;
use verilox::rewrite::Rewriter;
use verilox::syntax::SyntaxKind;
use verilox::{Compiled, Sources};

const NEW: &str = "zz_renamed";

/// RTLIL names ports after the first of several instances, in name order, and
/// gives a cell with the name of a wire a number. A port has its position as
/// name while one before it has the same name.
const NAMED_BY_ORDER: [&str; 7] = [
    "emit_error_port_name.sv",
    "emit_port_name_twice.sv",
    "port_name_twice.sv",
    "rtlil_port_name_twice.sv",
    "rtlil_signals_above.sv",
    "rtlil_upward_block.sv",
    "sibling_read_repeated.sv",
];

fn compile(text: &str) -> Compiled {
    let mut sources = Sources::default();
    sources.expand = true;
    sources.texts.push(("t.sv".into(), text.into()));
    verilox::compile(&sources).expect("texts need no files")
}

/// A line of RTLIL without the numbers that follow the order of names: those
/// of ports, of cells and of modules and wires that would have equal names.
fn without_numbers(line: &str) -> String {
    let number = |word: &str| !word.is_empty() && word.bytes().all(|b| b.is_ascii_digit());
    let mut out: Vec<&str> = Vec::new();
    for word in line.split(' ') {
        if number(word) && matches!(out.last(), Some(&"input" | &"output" | &"inout")) {
            continue;
        }
        let mut kept = word;
        // A module of equal names has the number after a parameter's value.
        while let Some((name, n)) = kept.rsplit_once(['$', '_']) {
            if !number(n) || !word.starts_with(['\\', '$']) {
                break;
            }
            kept = name;
        }
        out.push(
            match kept.strip_suffix("_Y").and_then(|k| k.rsplit_once('$')) {
                Some((name, n)) if number(n) => name,
                _ => kept,
            },
        );
    }
    out.join(" ")
}

/// RTLIL, unless it has errors, and diagnostic codes with `NEW` written as
/// `old`, in name order. A signal has the end `$inner` only while its name is
/// that of a port.
fn outcome(c: &Compiled, old: &str) -> (Vec<String>, Vec<String>) {
    let rtlil = verilox::codegen::emit_rtlil(&c.design);
    let mut text = rtlil.text.replace(NEW, old);
    for before in ['\\', '.'] {
        let name = format!("{before}{old}");
        text = text.replace(&format!("{name}$inner"), &name);
    }
    let mut lines: Vec<String> = text.lines().map(without_numbers).collect();
    if rtlil
        .diagnostics
        .iter()
        .any(|d| d.severity() == Severity::Error)
    {
        lines.clear();
    }
    lines.sort();
    let mut codes: Vec<String> = (c.diagnostics.iter())
        .chain(&rtlil.diagnostics)
        .map(|d| format!("{:?}", d.code))
        .collect();
    codes.sort();
    (lines, codes)
}

/// Modules and interfaces with the identifiers written in them.
fn names(c: &Compiled) -> Vec<(String, BTreeSet<String>)> {
    let lib = c.library();
    lib.definitions
        .iter()
        .filter(|d| matches!(d.kind, DefKind::Module | DefKind::Interface))
        .map(|d| {
            let idents = d
                .node
                .descendants_with_tokens()
                .filter_map(|e| e.into_token())
                .filter(|t| t.kind() == SyntaxKind::Ident)
                .map(|t| t.text().to_string());
            (d.name.clone(), idents.collect())
        })
        .collect()
}

#[test]
fn accepted_renames_keep_the_design() {
    let mut wrong = Vec::new();
    let mut accepted = 0;
    for stage in ["elab", "dataflow", "codegen"] {
        let dir = verilox_testkit::fixtures_root().join(stage);
        let mut files: Vec<_> = std::fs::read_dir(dir)
            .expect("fixture directory")
            .map(|e| e.expect("fixture").path())
            .collect();
        files.sort();
        // Unoptimized, every fixture would take many minutes.
        if cfg!(debug_assertions) {
            files = files.into_iter().step_by(16).collect();
        }
        for path in files {
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let before = compile(&text);
            if before.has_errors() {
                continue;
            }
            for (module, idents) in names(&before) {
                for old in idents {
                    let mut r = Rewriter::new();
                    if r.rename(&before, &module, &old, NEW).is_err() {
                        continue;
                    }
                    accepted += 1;
                    let files = r.finish(&before).expect("a checked edit");
                    let after = compile(&files[0].1);
                    let same = outcome(&after, &old) == outcome(&before, &old);
                    if !same && !NAMED_BY_ORDER.iter().any(|n| path.ends_with(n)) {
                        wrong.push(format!("{} {module}.{old}", path.display()));
                    }
                }
                // `.*` looks for a signal of the port's name.
                let mut r = Rewriter::new();
                if !text.contains(".*")
                    && r.add_port(&before, &module, Direction::In, "", NEW).is_ok()
                {
                    let files = r.finish(&before).expect("a checked edit");
                    if compile(&files[0].1).has_errors() {
                        wrong.push(format!("{} {module} + port", path.display()));
                    }
                }
            }
        }
    }
    assert!(accepted > 100, "{accepted}");
    assert!(
        wrong.is_empty(),
        "{} of {accepted}:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}
