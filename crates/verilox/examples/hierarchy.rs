// SPDX-License-Identifier: Apache-2.0
//! Prints the instance tree with each instance's parameters.
//!
//! `cargo run -p verilox --example hierarchy -- design.sv [more.sv ...]`

use std::path::PathBuf;
use std::process::ExitCode;

use verilox::elab::ParamValue;

fn main() -> ExitCode {
    let files: Vec<PathBuf> = std::env::args().skip(1).map(PathBuf::from).collect();
    let compiled = match verilox::compile(&verilox::Sources {
        files,
        ..verilox::Sources::default()
    }) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    for d in &compiled.diagnostics {
        eprintln!("{}", d.render(&compiled.db));
    }
    let design = &compiled.design;
    for id in design.preorder() {
        let inst = &design.instances[id];
        let depth = std::iter::successors(inst.parent, |p| design.instances[*p].parent).count();
        let params: Vec<String> = inst
            .params
            .iter()
            .filter(|p| !p.local)
            .map(|p| match &p.value {
                ParamValue::Value(v, _) => format!("{}={}", p.name, v.display()),
                ParamValue::Type(t) => format!("{}={}", p.name, t.display()),
            })
            .collect();
        println!(
            "{}{} ({}) {}",
            "  ".repeat(depth),
            inst.name,
            inst.definition,
            params.join(" ")
        );
    }
    if compiled.has_errors() {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}
