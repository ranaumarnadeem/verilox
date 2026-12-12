//! Snapshot tests: every active fixture of a stage is rendered and compared
//! with `tests/snapshots/<stage>/`. Snapshot format: `tests/fixtures/README.md`.

use verilox_testkit::{run_stage, Stage};

fn report(stage: Stage, ran: usize, skipped: usize) {
    eprintln!("[{stage}] ran {ran}, skipped {skipped} (inactive)");
}

#[test]
fn preprocess() {
    let s = run_stage(Stage::Preprocess, |_fx| {
        unimplemented!("preprocess with fx defines and includes, dump expanded text")
    });
    report(Stage::Preprocess, s.ran, s.skipped);
}

#[test]
fn lex() {
    let s = run_stage(Stage::Lex, |_fx| {
        unimplemented!("lex fx.source, dump one token per line with span")
    });
    report(Stage::Lex, s.ran, s.skipped);
}

#[test]
fn parse() {
    let s = run_stage(Stage::Parse, |_fx| {
        unimplemented!("parse fx.source, dump the CST and check diagnostics")
    });
    report(Stage::Parse, s.ran, s.skipped);
}

#[test]
fn elab() {
    let s = run_stage(Stage::Elab, |_fx| {
        unimplemented!("elaborate with fx.directives.top, dump hierarchy, params, widths")
    });
    report(Stage::Elab, s.ran, s.skipped);
}

#[test]
fn dataflow() {
    let s = run_stage(Stage::Dataflow, |_fx| {
        unimplemented!("elaborate, run dataflow, dump drivers and loads per signal")
    });
    report(Stage::Dataflow, s.ran, s.skipped);
}

#[test]
fn codegen() {
    let s = run_stage(Stage::Codegen, |_fx| {
        unimplemented!("parse and re-emit; round-trip fixtures must equal fx.source")
    });
    report(Stage::Codegen, s.ran, s.skipped);
}
