// SPDX-License-Identifier: Apache-2.0
//! Shows what drives a signal and the inputs and registers its value
//! depends on.
//!
//! `cargo run -p verilox --example drivers -- top.y design.sv [more.sv ...]`

use std::path::PathBuf;
use std::process::ExitCode;

use verilox::analysis::signal_name;
use verilox::elab::SignalId;

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let Some(target) = args.next() else {
        eprintln!("usage: drivers <top.signal> <files...>");
        return ExitCode::from(2);
    };
    let files: Vec<PathBuf> = args.map(PathBuf::from).collect();
    let mut sources = verilox::Sources::default();
    sources.files = files;
    let compiled = match verilox::compile(&sources) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    let design = &compiled.design;
    let Some(sig) = design.find_signal(&target) else {
        eprintln!("no signal '{target}'");
        return ExitCode::from(2);
    };
    let df = compiled.dataflow();
    let name = |s: SignalId, lsb: u32, w: u32| signal_name(design, s, lsb, w);
    for d in df.drivers_of(sig) {
        println!(
            "{} <- {}",
            name(d.signal, d.lsb, d.width),
            d.value.text(&name)
        );
    }
    let fan_in = df.fan_in(sig);
    let sources: Vec<String> = fan_in
        .signals
        .iter()
        .map(|s| name(*s, 0, u32::MAX))
        .collect();
    println!("depends on: {}", sources.join(", "));
    if !fan_in.cells.is_empty() {
        let cells: Vec<&str> = fan_in
            .cells
            .iter()
            .map(|c| design[*c].path.as_str())
            .collect();
        println!("through cells: {}", cells.join(", "));
    }
    ExitCode::SUCCESS
}
