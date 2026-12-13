// SPDX-License-Identifier: Apache-2.0
//! The test-case catalogue in `TESTING.md`.
//!
//! `TESTING.md` is both documentation and data. Two kinds of table rows are
//! read from it:
//!
//! ```text
//! | PP-01 | `preprocess/define_object` | 22.5.1 | 1 | object-like macros |   test case
//! | 22.5.1 | `define | 1 |                                                     clause in scope
//! ```
//!
//! Scope rows are only read between `<!-- scope:begin -->` and
//! `<!-- scope:end -->`, so other tables in the file are never misread.
//!
//! A test-case row has an ID (`PP-01`), the fixture path `stage/name`, the
//! LRM clauses it covers, the phase in which it must exist, and a description.
//! A scope row has a clause number (or `VLX-*` tag), a title and the phase in
//! which it must be covered by at least one fixture.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;

use crate::{is_valid_lrm_ref, testing_md, Fixture, Stage};

/// One planned or existing test case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Case ID, e.g. `PA-042`.
    pub id: String,
    /// Stage taken from the fixture path.
    pub stage: Stage,
    /// Fixture file stem.
    pub name: String,
    /// LRM clauses or `VLX-*` tags.
    pub lrm: Vec<String>,
    /// Phase in which the fixture must exist.
    pub phase: u8,
    /// What the case checks.
    pub desc: String,
    /// Line in `TESTING.md`, for error messages.
    pub line: usize,
}

/// One clause (or verilox tag) that the project promises to test.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeItem {
    /// Clause number such as `11.6`, or a tag such as `VLX-NETLIST`.
    pub clause: String,
    /// Clause title.
    pub title: String,
    /// Phase by which at least one fixture must cover it.
    pub phase: u8,
}

/// Parsed `TESTING.md`.
#[derive(Debug, Clone, Default)]
pub struct Catalogue {
    /// Test cases in file order.
    pub entries: Vec<Entry>,
    /// Clauses in scope in file order.
    pub scope: Vec<ScopeItem>,
}

/// ID prefix required for each stage.
pub fn id_prefix(stage: Stage) -> &'static str {
    match stage {
        Stage::Preprocess => "PP",
        Stage::Lex => "LX",
        Stage::Parse => "PA",
        Stage::Elab => "EL",
        Stage::Dataflow => "DF",
        Stage::Codegen => "CG",
    }
}

fn is_case_id(s: &str) -> bool {
    match s.split_once('-') {
        Some((p, n)) => {
            p.len() == 2
                && p.chars().all(|c| c.is_ascii_uppercase())
                && !n.is_empty()
                && n.chars().all(|c| c.is_ascii_digit())
        }
        None => false,
    }
}

fn split_list(s: &str) -> Vec<String> {
    s.split(',')
        .map(|x| x.trim().to_string())
        .filter(|x| !x.is_empty())
        .collect()
}

/// Parses catalogue text. Returns every malformed row as an error.
pub fn parse(text: &str) -> Result<Catalogue, Vec<String>> {
    let mut cat = Catalogue::default();
    let mut errors = Vec::new();
    let mut in_scope_section = false;

    for (idx, raw) in text.lines().enumerate() {
        let line = idx + 1;
        let row = raw.trim();
        if row.contains("<!-- scope:begin -->") {
            in_scope_section = true;
            continue;
        }
        if row.contains("<!-- scope:end -->") {
            in_scope_section = false;
            continue;
        }
        if !row.starts_with('|') {
            continue;
        }
        let cells: Vec<&str> = row.trim_matches('|').split('|').map(str::trim).collect();
        let Some(first) = cells.first() else { continue };

        if is_case_id(first) {
            if cells.len() < 5 {
                errors.push(format!("TESTING.md:{line}: case row needs 5 columns"));
                continue;
            }
            let path = cells[1].trim_matches('`');
            let Some((stage_s, name)) = path.split_once('/') else {
                errors.push(format!("TESTING.md:{line}: fixture must be `stage/name`"));
                continue;
            };
            let Some(stage) = Stage::ALL.into_iter().find(|s| s.dir_name() == stage_s) else {
                errors.push(format!("TESTING.md:{line}: unknown stage '{stage_s}'"));
                continue;
            };
            let Ok(phase) = cells[3].parse::<u8>() else {
                errors.push(format!("TESTING.md:{line}: phase must be a number"));
                continue;
            };
            let lrm = split_list(cells[2]);
            for r in &lrm {
                if !is_valid_lrm_ref(r) {
                    errors.push(format!("TESTING.md:{line}: malformed LRM ref '{r}'"));
                }
            }
            cat.entries.push(Entry {
                id: first.to_string(),
                stage,
                name: name.to_string(),
                lrm,
                phase,
                desc: cells[4].to_string(),
                line,
            });
        } else if in_scope_section && is_valid_lrm_ref(first) && cells.len() >= 3 {
            match cells[2].parse::<u8>() {
                Ok(phase) => cat.scope.push(ScopeItem {
                    clause: first.to_string(),
                    title: cells[1].to_string(),
                    phase,
                }),
                Err(_) => errors.push(format!("TESTING.md:{line}: scope phase must be a number")),
            }
        }
    }

    if errors.is_empty() {
        Ok(cat)
    } else {
        Err(errors)
    }
}

/// Loads and parses `TESTING.md` from the workspace root.
pub fn load() -> Result<Catalogue, Vec<String>> {
    let path = testing_md();
    let text = fs::read_to_string(&path).map_err(|e| vec![format!("{}: {e}", path.display())])?;
    parse(&text)
}

/// True if a fixture reference `r` covers scope clause `clause`:
/// equal, or a sub-clause of it (`22.5.1` covers `22.5`).
pub fn covers(r: &str, clause: &str) -> bool {
    r == clause
        || r.strip_prefix(clause)
            .is_some_and(|rest| rest.starts_with('.'))
}

impl Catalogue {
    /// True if `r` names a scope clause or a sub-clause of one.
    pub fn in_scope(&self, r: &str) -> bool {
        self.scope.iter().any(|s| covers(r, &s.clause))
    }

    /// Every inconsistency between the catalogue and the fixtures on disk.
    /// Entries and scope items later than `current_phase` may be missing.
    pub fn check(&self, fixtures: &[Fixture], current_phase: u8) -> Vec<String> {
        let mut problems = Vec::new();

        let mut ids = BTreeSet::new();
        let mut keys = BTreeSet::new();
        for e in &self.entries {
            if !ids.insert(e.id.clone()) {
                problems.push(format!("TESTING.md:{}: duplicate case ID {}", e.line, e.id));
            }
            if !keys.insert((e.stage, e.name.clone())) {
                problems.push(format!(
                    "TESTING.md:{}: fixture {}/{} listed twice",
                    e.line, e.stage, e.name
                ));
            }
            if !e.id.starts_with(id_prefix(e.stage)) {
                problems.push(format!(
                    "TESTING.md:{}: {} should start with {} for stage {}",
                    e.line,
                    e.id,
                    id_prefix(e.stage),
                    e.stage
                ));
            }
            if e.lrm.is_empty() {
                problems.push(format!("TESTING.md:{}: {} has no LRM refs", e.line, e.id));
            }
            for r in &e.lrm {
                if !self.in_scope(r) {
                    problems.push(format!(
                        "TESTING.md:{}: {} references '{r}', which is not in the scope table",
                        e.line, e.id
                    ));
                }
            }
        }

        let mut seen_scope = BTreeSet::new();
        for s in &self.scope {
            if !seen_scope.insert(s.clause.clone()) {
                problems.push(format!(
                    "TESTING.md: scope clause {} listed twice",
                    s.clause
                ));
            }
        }

        let by_key: BTreeMap<(Stage, &str), &Fixture> = fixtures
            .iter()
            .map(|f| ((f.directives.stage, f.name.as_str()), f))
            .collect();

        for f in fixtures {
            let rel = format!("{}/{}", f.directives.stage, f.name);
            let Some(e) = self
                .entries
                .iter()
                .find(|e| e.stage == f.directives.stage && e.name == f.name)
            else {
                problems.push(format!("{rel}: fixture is not listed in TESTING.md"));
                continue;
            };
            if f.directives.lrm.is_empty() {
                problems.push(format!("{rel}: missing @lrm"));
            }
            let mut a = f.directives.lrm.clone();
            let mut b = e.lrm.clone();
            a.sort();
            b.sort();
            if a != b {
                problems.push(format!(
                    "{rel}: @lrm {a:?} differs from TESTING.md:{} ({b:?})",
                    e.line
                ));
            }
            if f.directives.phase != e.phase {
                problems.push(format!(
                    "{rel}: @phase {} differs from TESTING.md:{} (phase {})",
                    f.directives.phase, e.line, e.phase
                ));
            }
        }

        for e in &self.entries {
            if e.phase <= current_phase && !by_key.contains_key(&(e.stage, e.name.as_str())) {
                problems.push(format!(
                    "TESTING.md:{}: {} ({}/{}) is due in phase {} but the fixture does not exist",
                    e.line, e.id, e.stage, e.name, e.phase
                ));
            }
        }

        for s in &self.scope {
            if s.phase > current_phase {
                continue;
            }
            let covered = fixtures
                .iter()
                .any(|f| f.directives.lrm.iter().any(|r| covers(r, &s.clause)));
            if !covered {
                problems.push(format!(
                    "scope clause {} ({}) is due in phase {} but no fixture covers it",
                    s.clause, s.title, s.phase
                ));
            }
        }

        problems
    }

    /// Human-readable coverage report: fixtures per stage and clause coverage.
    pub fn report(&self, fixtures: &[Fixture]) -> String {
        let exists = |e: &Entry| {
            fixtures
                .iter()
                .any(|f| f.directives.stage == e.stage && f.name == e.name)
        };
        let mut out = String::from("Fixtures per stage (written / catalogued)\n");
        for stage in Stage::ALL {
            let all: Vec<_> = self.entries.iter().filter(|e| e.stage == stage).collect();
            let written = all.iter().filter(|e| exists(e)).count();
            out.push_str(&format!(
                "  {:<11} {:>3} / {:>3}\n",
                stage.dir_name(),
                written,
                all.len()
            ));
        }
        let total = self.entries.len();
        let written = self.entries.iter().filter(|e| exists(e)).count();
        out.push_str(&format!(
            "  {:<11} {:>3} / {:>3}\n\n",
            "total", written, total
        ));

        out.push_str("Clause coverage (fixtures written / catalogued)\n");
        for s in &self.scope {
            let planned = self
                .entries
                .iter()
                .filter(|e| e.lrm.iter().any(|r| covers(r, &s.clause)))
                .count();
            let written = fixtures
                .iter()
                .filter(|f| f.directives.lrm.iter().any(|r| covers(r, &s.clause)))
                .count();
            let flag = if planned == 0 {
                "  <- no cases planned"
            } else {
                ""
            };
            out.push_str(&format!(
                "  {:<14} p{} {:>3} / {:>3}  {}{}\n",
                s.clause, s.phase, written, planned, s.title, flag
            ));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
# Catalogue

<!-- scope:begin -->
| Clause | Title | Phase |
|---|---|---|
| 22.5 | `define | 1 |
| VLX-NETLIST | Gate-level netlists | 1 |
<!-- scope:end -->

| 1 | not a scope row | x |

| ID | Fixture | LRM | Phase | Checks |
|---|---|---|---|---|
| PP-01 | `preprocess/define_object` | 22.5.1 | 1 | object-like macros |
| PA-090 | `parse/gate_level_netlist` | VLX-NETLIST, 28.3 | 1 | cells |
";

    #[test]
    fn parses_rows() {
        let c = parse(SAMPLE).unwrap();
        assert_eq!(c.scope.len(), 2);
        assert_eq!(c.entries.len(), 2);
        assert_eq!(c.entries[0].id, "PP-01");
        assert_eq!(c.entries[0].stage, Stage::Preprocess);
        assert_eq!(c.entries[1].lrm, vec!["VLX-NETLIST", "28.3"]);
        assert!(c.in_scope("22.5.1"));
        assert!(c.in_scope("VLX-NETLIST"));
        assert!(!c.in_scope("28.3"));
    }

    #[test]
    fn check_flags_out_of_scope_refs() {
        let c = parse(SAMPLE).unwrap();
        let problems = c.check(&[], 0);
        assert!(
            problems.iter().any(|p| p.contains("'28.3'")),
            "{problems:?}"
        );
        assert!(!problems.iter().any(|p| p.contains("due in phase")));
        let problems = c.check(&[], 1);
        assert!(problems
            .iter()
            .any(|p| p.contains("PP-01") && p.contains("does not exist")));
        assert!(problems.iter().any(|p| p.contains("scope clause 22.5")));
    }

    #[test]
    fn covers_subclauses() {
        assert!(covers("22.5.1", "22.5"));
        assert!(covers("22.5", "22.5"));
        assert!(!covers("22.50", "22.5"));
        assert!(!covers("22", "22.5"));
    }

    #[test]
    fn rejects_bad_rows() {
        let bad = "| PP-01 | `nostage` | 1 | 1 | x |\n| PA-1 | `parse/x` | 1 | z | x |\n";
        let errs = parse(bad).unwrap_err();
        assert_eq!(errs.len(), 2, "{errs:?}");
    }
}
