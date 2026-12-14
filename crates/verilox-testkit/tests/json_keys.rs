// SPDX-License-Identifier: Apache-2.0
//! The key paths of the two JSON documents, collected from every active elab
//! and dataflow fixture, match `tests/json-keys.txt`. Within a schema
//! version keys are only added, so a listed path that no fixture produces
//! anymore is a breaking change. Set `VERILOX_UPDATE_KEYS=1` to rewrite the
//! list after adding keys.

use std::collections::BTreeSet;
use std::fs;

use serde_json::Value;
use verilox_testkit::pipeline::elaborate_fixture;
use verilox_testkit::{discover, workspace_root, Stage};

/// Objects keyed by data, such as parameter names, rather than by field.
const MAPS: &[&str] = &["instances[].params"];

fn paths(prefix: &str, v: &Value, out: &mut BTreeSet<String>) {
    match v {
        Value::Object(map) if MAPS.contains(&prefix) => {
            if !map.is_empty() {
                out.insert(format!("{prefix}.*"));
            }
        }
        Value::Object(map) => {
            for (k, child) in map {
                let p = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                out.insert(p.clone());
                paths(&p, child, out);
            }
        }
        Value::Array(items) => {
            for child in items {
                paths(&format!("{prefix}[]"), child, out);
            }
        }
        _ => {}
    }
}

fn collect(doc: &str, text: &str, out: &mut BTreeSet<String>) {
    let mut found = BTreeSet::new();
    if let Ok(v) = serde_json::from_str::<Value>(text) {
        paths("", &v, &mut found);
    }
    out.extend(found.into_iter().map(|p| format!("{doc} {p}")));
}

#[test]
fn json_keys_match_the_list() {
    let mut found = BTreeSet::new();
    for stage in [Stage::Elab, Stage::Dataflow] {
        let (fixtures, errors) = discover(stage);
        assert!(errors.is_empty(), "{errors:?}");
        for fx in fixtures.iter().filter(|f| f.is_active()) {
            let e = elaborate_fixture(fx);
            collect("elab", &verilox_elab::to_json(&e.design), &mut found);
            let df = verilox_analysis::analyze(&e.design);
            let loc = |_| String::new();
            collect(
                "dataflow",
                &verilox_analysis::to_json(&e.design, &df, &loc),
                &mut found,
            );
        }
    }
    let path = workspace_root().join("tests/json-keys.txt");
    if std::env::var_os("VERILOX_UPDATE_KEYS").is_some() {
        let mut text: String = found.iter().map(|p| format!("{p}\n")).collect();
        text.insert_str(
            0,
            "# Key paths of the JSON documents; see tests/json_keys.rs.\n",
        );
        fs::write(&path, text).unwrap();
        return;
    }
    let listed: BTreeSet<String> = fs::read_to_string(&path)
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_string)
        .collect();
    let gone: Vec<&String> = listed.difference(&found).collect();
    let new: Vec<&String> = found.difference(&listed).collect();
    assert!(
        gone.is_empty(),
        "keys no fixture produces anymore (removed or renamed): {gone:?}"
    );
    assert!(
        new.is_empty(),
        "keys missing from tests/json-keys.txt; rerun with VERILOX_UPDATE_KEYS=1: {new:?}"
    );
}
