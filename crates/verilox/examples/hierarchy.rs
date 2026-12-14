// SPDX-License-Identifier: Apache-2.0
//! Prints the instance tree with each instance's parameters.
//!
//! `cargo run -p verilox --example hierarchy -- design.sv [more.sv ...]`

use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let files: Vec<PathBuf> = std::env::args().skip(1).map(PathBuf::from).collect();
    let mut sources = verilox::Sources::default();
    sources.files = files;
    let compiled = match verilox::compile(&sources) {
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
        let inst = &design[id];
        let depth = std::iter::successors(inst.parent, |p| design[*p].parent).count();
        let params: Vec<String> = inst
            .params
            .iter()
            .filter(|p| !p.local)
            .map(|p| format!("{}={}", p.name, p.value.display()))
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
