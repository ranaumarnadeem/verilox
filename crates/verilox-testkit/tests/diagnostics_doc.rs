// SPDX-License-Identifier: Apache-2.0
//! `docs/diagnostics.md` lists every diagnostic code with a fixture that
//! produces it and what verilox reports, taken from the reviewed snapshot.
//! Regenerate with `VERILOX_UPDATE_DOCS=1 cargo test -p verilox-testkit
//! --test diagnostics_doc`.

use std::fmt::Write as _;
use std::fs;

use verilox_diag::Code;
use verilox_testkit::{discover, snapshots_root, workspace_root, Fixture, Stage};

const MAX_LINES: usize = 30;

fn severity(code: Code) -> &'static str {
    match code.as_str().as_bytes().first() {
        Some(b'E') => "error",
        Some(b'W') => "warning",
        _ => "note",
    }
}

/// Lines of a snapshot's diagnostics section that report `code`, with
/// their notes.
fn reported(fx: &Fixture, code: &str) -> Vec<String> {
    let path = snapshots_root()
        .join(fx.directives.stage.dir_name())
        .join(format!("{}.snap", fx.name));
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut inside = false;
    let mut keep = false;
    for line in text.lines() {
        match line {
            "== diagnostics ==" => inside = true,
            "== output ==" => break,
            _ if !inside => {}
            l if l.starts_with("  note:") => {
                if keep {
                    out.push(l.to_string());
                }
            }
            l => {
                keep = l.starts_with(&format!("{code} "));
                if keep {
                    out.push(l.to_string());
                }
            }
        }
    }
    out
}

fn body(fx: &Fixture) -> String {
    let lines: Vec<&str> = fx
        .source
        .lines()
        .skip_while(|l| l.trim().is_empty() || l.trim_start().starts_with("//"))
        .collect();
    let mut text = lines
        .iter()
        .take(MAX_LINES)
        .copied()
        .collect::<Vec<_>>()
        .join("\n");
    if lines.len() > MAX_LINES {
        text.push_str("\n// ...");
    }
    text
}

fn generate() -> String {
    let mut fixtures: Vec<Fixture> = Stage::ALL.iter().flat_map(|&s| discover(s).0).collect();
    fixtures.sort_by(|a, b| (a.directives.stage, &a.name).cmp(&(b.directives.stage, &b.name)));
    let mut out = String::from(
        "# Diagnostics\n\n\
         Every diagnostic has a stable code: `E-` for errors, `W-` for warnings and\n\
         `N-` for notes. Messages are lowercase and name the construct. Each entry\n\
         below shows a test fixture that produces the code and what verilox reports\n\
         for it. Positions are `line:col` in the fixture.\n\n\
         This file is generated from the fixtures and their snapshots by\n\
         `crates/verilox-testkit/tests/diagnostics_doc.rs`.\n",
    );
    for &code in Code::ALL {
        let name = code.as_str();
        let _ = write!(
            out,
            "\n## `{name}`\n\n{}, {}.\n",
            code.description(),
            severity(code)
        );
        let example = fixtures.iter().find_map(|fx| {
            if !fx.directives.diags.iter().any(|d| d == name) {
                return None;
            }
            let lines = reported(fx, name);
            (!lines.is_empty()).then_some((fx, lines))
        });
        match example {
            Some((fx, lines)) => {
                let rel = fx
                    .path
                    .strip_prefix(workspace_root())
                    .map(|p| p.display().to_string().replace('\\', "/"))
                    .unwrap_or_else(|_| fx.name.clone());
                let _ = write!(
                    out,
                    "\nExample, `{rel}`:\n\n```systemverilog\n{}\n```\n\nReports:\n\n```text\n{}\n```\n",
                    body(fx),
                    lines.join("\n")
                );
            }
            None => out.push_str("\nNo fixture produces this code yet.\n"),
        }
    }
    out
}

#[test]
fn diagnostics_doc_is_current() {
    let path = workspace_root().join("docs/diagnostics.md");
    let text = generate();
    if std::env::var_os("VERILOX_UPDATE_DOCS").is_some() {
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let _ = fs::write(&path, &text);
        return;
    }
    let current = fs::read_to_string(&path).unwrap_or_default();
    assert!(
        current == text,
        "docs/diagnostics.md is stale; run VERILOX_UPDATE_DOCS=1 cargo test -p verilox-testkit --test diagnostics_doc"
    );
}
