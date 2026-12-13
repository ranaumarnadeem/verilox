// SPDX-License-Identifier: Apache-2.0
//! Differential test (TESTING.md, L7): the elaboration of every active elab
//! fixture matches its slang reference in `tests/reference/elab/`, under the
//! comparison rules of `tests/reference/README.md`.

use std::collections::BTreeMap;
use std::fs;

use serde_json::Value;
use verilox_testkit::pipeline::elaborate_fixture;
use verilox_testkit::{discover, workspace_root, Stage};

/// `8'h10` becomes `16`; values with x, z or `?` digits and other text stay.
fn norm_value(v: &str) -> String {
    let v = v.trim();
    let Some(q) = v.find('\'') else {
        return v.to_string();
    };
    let (size, rest) = v.split_at(q);
    if !size.chars().all(|c| c.is_ascii_digit()) {
        return v.to_string();
    }
    let rest = &rest[1..];
    let rest = rest.strip_prefix(['s', 'S']).unwrap_or(rest);
    let mut chars = rest.chars();
    let radix = match chars.next().map(|c| c.to_ascii_lowercase()) {
        Some('b') => 2,
        Some('o') => 8,
        Some('d') => 10,
        Some('h') => 16,
        _ => return v.to_string(),
    };
    let digits: String = chars.filter(|c| *c != '_').collect();
    if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
        return v.to_string();
    }
    let mut value: Vec<u32> = vec![0];
    for c in digits.chars() {
        let mut carry = c.to_digit(radix).unwrap_or(0);
        for limb in value.iter_mut() {
            let x = u64::from(*limb) * u64::from(radix) + u64::from(carry);
            *limb = x as u32;
            carry = (x >> 32) as u32;
        }
        if carry != 0 {
            value.push(carry);
        }
    }
    let mut out = Vec::new();
    while value.iter().any(|&l| l != 0) {
        let mut rem = 0u64;
        for limb in value.iter_mut().rev() {
            let x = (rem << 32) | u64::from(*limb);
            *limb = (x / 10) as u32;
            rem = x % 10;
        }
        out.push(char::from(b'0' + rem as u8));
    }
    if out.is_empty() {
        return "0".to_string();
    }
    out.iter().rev().collect()
}

fn index(doc: &Value) -> BTreeMap<String, Value> {
    let mut out = BTreeMap::new();
    for inst in doc["instances"].as_array().into_iter().flatten() {
        let mut inst = inst.clone();
        if let Some(params) = inst.get_mut("params").and_then(Value::as_object_mut) {
            for v in params.values_mut() {
                if let Some(s) = v.as_str() {
                    *v = Value::String(norm_value(s));
                }
            }
        }
        if let Some(path) = inst["path"].as_str() {
            out.insert(path.to_string(), inst);
        }
    }
    out
}

fn diff(actual: &Value, expected: &Value) -> Vec<String> {
    let mut problems = Vec::new();
    if actual["tops"] != expected["tops"] {
        problems.push(format!("tops: {} != {}", actual["tops"], expected["tops"]));
    }
    let (a, e) = (index(actual), index(expected));
    for path in e.keys().filter(|p| !a.contains_key(*p)) {
        problems.push(format!("missing instance {path}"));
    }
    for path in a.keys().filter(|p| !e.contains_key(*p)) {
        problems.push(format!("unexpected instance {path}"));
    }
    for (path, ai) in &a {
        let Some(ei) = e.get(path) else { continue };
        for key in ["definition", "kind", "params", "ports", "scopes"] {
            if ai.get(key) != ei.get(key) {
                problems.push(format!(
                    "{path}: {key} {} != {}",
                    ai.get(key).unwrap_or(&Value::Null),
                    ei.get(key).unwrap_or(&Value::Null)
                ));
            }
        }
        let sigs = |v: &Value| -> BTreeMap<String, Value> {
            v["signals"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|s| Some((s["name"].as_str()?.to_string(), s.clone())))
                .collect()
        };
        let (asig, esig) = (sigs(ai), sigs(ei));
        for name in esig.keys().filter(|n| !asig.contains_key(*n)) {
            problems.push(format!("{path}: missing signal {name}"));
        }
        for name in asig.keys().filter(|n| !esig.contains_key(*n)) {
            problems.push(format!("{path}: unexpected signal {name}"));
        }
        for (name, s) in &asig {
            let Some(r) = esig.get(name) else { continue };
            for key in ["width", "signed", "kind", "unpacked"] {
                if s.get(key) != r.get(key) {
                    problems.push(format!(
                        "{path}.{name}: {key} {} != {}",
                        s.get(key).unwrap_or(&Value::Null),
                        r.get(key).unwrap_or(&Value::Null)
                    ));
                }
            }
        }
    }
    problems
}

#[test]
fn norm_value_matches_the_python_rules() {
    assert_eq!(norm_value("8'h10"), "16");
    assert_eq!(
        norm_value("200'h80000000000000000000000000000000000000000000000000"),
        "803469022129495137770981046170581301261101496891396417650688"
    );
    assert_eq!(norm_value("4'b10x1"), "4'b10x1");
    assert_eq!(norm_value("-8'sd16"), "-8'sd16");
    assert_eq!(norm_value("12"), "12");
}

#[test]
fn elaboration_matches_slang() {
    let refs = workspace_root().join("tests/reference/elab");
    let (fixtures, errors) = discover(Stage::Elab);
    assert!(errors.is_empty(), "{errors:?}");
    let mut failures = Vec::new();
    let mut compared = 0;
    for fx in fixtures.iter().filter(|f| f.is_active()) {
        let Ok(text) = fs::read_to_string(refs.join(format!("{}.json", fx.name))) else {
            continue;
        };
        let expected: Value = match serde_json::from_str(&text) {
            Ok(v) => v,
            Err(e) => {
                failures.push(format!("{}: bad reference: {e}", fx.name));
                continue;
            }
        };
        let e = elaborate_fixture(fx);
        let actual: Value = match serde_json::from_str(&verilox_elab::to_json(&e.design)) {
            Ok(v) => v,
            Err(err) => {
                failures.push(format!("{}: bad dump: {err}", fx.name));
                continue;
            }
        };
        compared += 1;
        let problems = diff(&actual, &expected);
        if !problems.is_empty() {
            failures.push(format!("{}:\n  {}", fx.name, problems.join("\n  ")));
        }
    }
    eprintln!("[reference] compared {compared}");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
