// SPDX-License-Identifier: Apache-2.0
//! Snapshot tests: every active fixture of a stage is rendered and compared
//! with `tests/snapshots/<stage>/`. Snapshot format: `tests/fixtures/README.md`.

use verilox_testkit::pipeline::{
    codegen_fixture, dataflow_fixture, elab_fixture, lex_fixture, parse_fixture, preprocess_fixture,
};
use verilox_testkit::{run_stage, Stage};

fn report(stage: Stage, ran: usize, skipped: usize) {
    eprintln!("[{stage}] ran {ran}, skipped {skipped} (inactive)");
}

#[test]
fn preprocess() {
    let s = run_stage(Stage::Preprocess, |fx| preprocess_fixture(fx).rendered);
    report(Stage::Preprocess, s.ran, s.skipped);
}

#[test]
fn lex() {
    let s = run_stage(Stage::Lex, |fx| lex_fixture(fx).rendered);
    report(Stage::Lex, s.ran, s.skipped);
}

#[test]
fn parse() {
    let s = run_stage(Stage::Parse, |fx| parse_fixture(fx).rendered);
    report(Stage::Parse, s.ran, s.skipped);
}

#[test]
fn elab() {
    let s = run_stage(Stage::Elab, |fx| elab_fixture(fx).rendered);
    report(Stage::Elab, s.ran, s.skipped);
}

#[test]
fn dataflow() {
    let s = run_stage(Stage::Dataflow, |fx| dataflow_fixture(fx).rendered);
    report(Stage::Dataflow, s.ran, s.skipped);
}

#[test]
fn codegen() {
    let s = run_stage(Stage::Codegen, |fx| codegen_fixture(fx).rendered);
    report(Stage::Codegen, s.ran, s.skipped);
}
