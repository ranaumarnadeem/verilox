// SPDX-License-Identifier: Apache-2.0
//! Invariant checks per stage, run on every active fixture.

use verilox_testkit::invariants::{
    deterministic, for_each_active, no_panic, parallel_matches_serial, round_trip, spans_in_bounds,
};
use verilox_testkit::pipeline::{
    codegen_fixture, dataflow_fixture, elab_fixture, lex_fixture, parse_fixture,
    preprocess_fixture, StageRun,
};
use verilox_testkit::{check_diagnostics, discover, Fixture, Stage};

fn hook(stage: Stage, fx: &Fixture) -> StageRun {
    match stage {
        Stage::Preprocess => preprocess_fixture(fx),
        Stage::Lex => lex_fixture(fx),
        Stage::Parse => parse_fixture(fx),
        Stage::Elab => elab_fixture(fx),
        Stage::Dataflow => dataflow_fixture(fx),
        Stage::Codegen => codegen_fixture(fx),
    }
}

fn check_stage(stage: Stage) {
    let problems = for_each_active(stage, |fx| {
        let run = no_panic(fx, || hook(stage, fx))?;
        deterministic(fx, |f| hook(stage, f).rendered)?;
        check_diagnostics(fx, &run.codes)?;
        spans_in_bounds(fx, &run.spans)?;
        let needs_round_trip = match stage {
            Stage::Preprocess | Stage::Lex | Stage::Parse => true,
            Stage::Codegen => fx.name.starts_with("roundtrip_"),
            _ => false,
        };
        if needs_round_trip {
            let printed = run
                .reprinted
                .as_deref()
                .ok_or_else(|| format!("{}: hook returned no reprint", fx.path.display()))?;
            round_trip(fx, printed)?;
        }
        Ok(())
    });
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}

#[test]
fn preprocess_invariants() {
    check_stage(Stage::Preprocess);
}

#[test]
fn lex_invariants() {
    check_stage(Stage::Lex);
}

#[test]
fn parse_invariants() {
    check_stage(Stage::Parse);
}

#[test]
fn elab_invariants() {
    check_stage(Stage::Elab);
}

#[test]
fn dataflow_invariants() {
    check_stage(Stage::Dataflow);
}

#[test]
fn codegen_invariants() {
    check_stage(Stage::Codegen);
}

#[test]
fn parallel_matches_serial_all_stages() {
    for stage in Stage::ALL {
        let active: Vec<Fixture> = discover(stage)
            .0
            .into_iter()
            .filter(|f| f.is_active())
            .collect();
        if active.is_empty() {
            continue;
        }
        if let Err(e) = parallel_matches_serial(&active, |fx| hook(stage, fx).rendered) {
            panic!("{e}");
        }
    }
}
