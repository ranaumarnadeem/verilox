//! `verilox` command-line interface.

use std::process::ExitCode;

const USAGE: &str = "\
verilox: parser, elaborator and analyzer for Verilog/SystemVerilog

USAGE:
    verilox <COMMAND> [ARGS]

COMMANDS:
    --version    Print version
    --help       Print this message

No analysis commands are available yet.";

fn main() -> ExitCode {
    let arg = std::env::args().nth(1);
    match arg.as_deref() {
        Some("--version") | Some("-V") => {
            println!("verilox {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        None | Some("--help") | Some("-h") => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!("error: unknown command '{other}'\n\n{USAGE}");
            ExitCode::from(2)
        }
    }
}
