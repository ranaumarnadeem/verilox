// SPDX-License-Identifier: Apache-2.0
//! Keeps `TESTING.md` (the catalogue) and `tests/fixtures/` in sync and
//! prints clause coverage.
//!
//! `cargo test -p verilox-testkit --test coverage -- --nocapture` shows the report.

use verilox_testkit::{catalogue, discover, Stage, CURRENT_PHASE};

fn all_fixtures() -> Vec<verilox_testkit::Fixture> {
    Stage::ALL.into_iter().flat_map(|s| discover(s).0).collect()
}

#[test]
fn catalogue_parses() {
    let cat = catalogue::load().unwrap_or_else(|e| panic!("{}", e.join("\n")));
    assert!(!cat.entries.is_empty(), "TESTING.md has no test cases");
    assert!(!cat.scope.is_empty(), "TESTING.md has no scope table");
}

#[test]
fn catalogue_matches_fixtures() {
    let cat = catalogue::load().unwrap_or_else(|e| panic!("{}", e.join("\n")));
    let problems = cat.check(&all_fixtures(), CURRENT_PHASE);
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}

#[test]
fn coverage_report() {
    let cat = catalogue::load().unwrap_or_else(|e| panic!("{}", e.join("\n")));
    eprintln!("\n{}", cat.report(&all_fixtures()));
}
