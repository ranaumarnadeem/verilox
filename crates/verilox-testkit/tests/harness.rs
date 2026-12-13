// SPDX-License-Identifier: Apache-2.0
//! Validates the fixture tree itself, active fixtures or not.

use verilox_testkit::{discover, fixtures_root, Expect, Stage, MAX_FIXTURE_LINES};

#[test]
fn all_fixtures_have_valid_headers() {
    let mut problems = Vec::new();
    for stage in Stage::ALL {
        problems.extend(discover(stage).1);
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn every_stage_has_fixtures() {
    for stage in Stage::ALL {
        let (fixtures, _) = discover(stage);
        assert!(!fixtures.is_empty(), "no fixtures for stage '{stage}'");
    }
}

#[test]
fn header_stage_matches_directory() {
    for stage in Stage::ALL {
        for fx in discover(stage).0 {
            assert_eq!(
                fx.directives.stage,
                stage,
                "{}: @test says '{}' but file is in '{}/'",
                fx.path.display(),
                fx.directives.stage,
                stage
            );
        }
    }
}

#[test]
fn fixtures_are_small() {
    for stage in Stage::ALL {
        for fx in discover(stage).0 {
            let n = fx.source.lines().count();
            assert!(
                n <= MAX_FIXTURE_LINES,
                "{}: {n} lines, limit is {MAX_FIXTURE_LINES}; split it",
                fx.path.display()
            );
        }
    }
}

#[test]
fn fixture_names_are_unique_per_stage() {
    for stage in Stage::ALL {
        let mut names: Vec<_> = discover(stage).0.into_iter().map(|f| f.name).collect();
        let total = names.len();
        names.sort();
        names.dedup();
        assert_eq!(total, names.len(), "duplicate fixture stems in '{stage}/'");
    }
}

#[test]
fn include_dirs_exist() {
    for stage in Stage::ALL {
        for fx in discover(stage).0 {
            for dir in fx.include_paths() {
                assert!(
                    dir.is_dir(),
                    "{}: @include '{}' does not exist",
                    fx.path.display(),
                    dir.display()
                );
            }
        }
    }
}

#[test]
fn library_files_exist() {
    for stage in Stage::ALL {
        for fx in discover(stage).0 {
            for file in fx.library_paths() {
                assert!(
                    file.is_file(),
                    "{}: @library '{}' does not exist",
                    fx.path.display(),
                    file.display()
                );
            }
        }
    }
}

#[test]
fn elab_and_dataflow_fixtures_name_a_top() {
    for stage in [Stage::Elab, Stage::Dataflow] {
        for fx in discover(stage).0 {
            assert!(
                fx.directives.top.is_some(),
                "{}: {stage} fixtures need @top",
                fx.path.display()
            );
        }
    }
}

#[test]
fn error_fixtures_exist() {
    // Error recovery is a first-class feature: keep negative tests around.
    let any_error = Stage::ALL
        .into_iter()
        .flat_map(|s| discover(s).0)
        .any(|f| f.directives.expect == Expect::Error);
    assert!(any_error, "add at least one @expect: error fixture");
}

#[test]
fn fixtures_root_is_found() {
    assert!(
        fixtures_root().is_dir(),
        "missing {}",
        fixtures_root().display()
    );
}

/// Codes listed in the registry table of `tests/fixtures/README.md`.
fn registered_codes() -> Vec<String> {
    let text = std::fs::read_to_string(fixtures_root().join("README.md")).unwrap_or_default();
    text.lines()
        .filter_map(|l| l.trim().strip_prefix("| `"))
        .filter_map(|l| l.split('`').next())
        .filter(|c| verilox_testkit::is_valid_diag_code(c))
        .map(str::to_string)
        .collect()
}

#[test]
fn diagnostic_codes_are_registered() {
    let registry = registered_codes();
    assert!(
        !registry.is_empty(),
        "no codes found in tests/fixtures/README.md"
    );
    let mut missing = Vec::new();
    for stage in Stage::ALL {
        for fx in discover(stage).0 {
            for code in &fx.directives.diags {
                if !registry.contains(code) {
                    missing.push(format!("{}: {code}", fx.path.display()));
                }
            }
        }
    }
    let catalogue = std::fs::read_to_string(verilox_testkit::testing_md()).unwrap();
    for word in catalogue.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-')) {
        if verilox_testkit::is_valid_diag_code(word)
            && word.len() > 4
            && word.contains('-')
            && !registry.iter().any(|r| r == word)
            && (word.starts_with("E-") || word.starts_with("W-") || word.starts_with("N-"))
        {
            missing.push(format!("TESTING.md: {word}"));
        }
    }
    missing.sort();
    missing.dedup();
    assert!(
        missing.is_empty(),
        "unregistered diagnostic codes (add them to tests/fixtures/README.md):\n{}",
        missing.join("\n")
    );
}
