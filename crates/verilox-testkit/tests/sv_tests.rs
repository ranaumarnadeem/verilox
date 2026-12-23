// SPDX-License-Identifier: Apache-2.0
//! The chipsalliance sv-tests suite, by directory:
//! `SV_TESTS=<clone> cargo test --release -p verilox-testkit --test sv_tests -- --ignored --nocapture`.
//! Each test is parsed, and elaborated when its `:type:` names elaboration
//! or simulation. `SV_TESTS_OUT=<file>` also writes one line per test.
//! `SV_TESTS_KNOWN=<file>` fails the run when the tests with a wrong verdict
//! are not the ones the file lists; `SV_TESTS_KNOWN_UPDATE=1` rewrites it.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use verilox_diag::{Diagnostic, Severity};
use verilox_hir::internal::{library, Input};
use verilox_span::SourceDb;
use verilox_syntax::{parse, preprocess, Define, Options, ParseOptions};

const STACK: usize = 1 << 30;
const TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Clone, Default)]
struct Header {
    name: String,
    tags: Vec<String>,
    should_fail: bool,
    unsynthesizable: bool,
    elaborate: bool,
    top: Option<String>,
    defines: Vec<String>,
}

fn header(text: &str) -> Header {
    let mut h = Header::default();
    for line in text.lines() {
        let Some((key, value)) = line
            .strip_prefix(':')
            .and_then(|l| l.split_once(':'))
            .map(|(k, v)| (k, v.trim()))
        else {
            continue;
        };
        match key {
            "name" => h.name = value.to_string(),
            "tags" => h.tags = value.split_whitespace().map(str::to_string).collect(),
            "should_fail_because" => h.should_fail = true,
            "unsynthesizable" => h.unsynthesizable = value == "1",
            "type" => h.elaborate = value.contains("elaboration") || value.contains("simulation"),
            "top_module" => h.top = Some(value.to_string()),
            "defines" => h.defines = value.split_whitespace().map(str::to_string).collect(),
            _ => {}
        }
    }
    h
}

enum Outcome {
    Pass,
    ExpectedFailure,
    MissedFailure,
    Error(String),
    Panic(String),
    Timeout,
}

impl Outcome {
    fn column(&self) -> usize {
        match self {
            Outcome::Pass => 0,
            Outcome::ExpectedFailure => 1,
            Outcome::MissedFailure => 2,
            Outcome::Error(_) => 3,
            Outcome::Panic(_) => 4,
            Outcome::Timeout => 5,
        }
    }
}

const COLUMNS: [&str; 6] = [
    "pass",
    "expected-fail",
    "missed-fail",
    "error",
    "panic",
    "timeout",
];

/// Rendered errors of preprocessing, parsing and, when `h.elaborate`,
/// elaboration.
fn errors(path: &Path, root: &Path, h: &Header) -> Vec<String> {
    let mut db = SourceDb::new();
    let Ok(file) = db.load(path) else {
        return vec![format!("cannot read {}", path.display())];
    };
    let mut options = Options::default();
    options.include_dirs = path.parent().into_iter().map(Path::to_path_buf).collect();
    options.include_dirs.push(root.to_path_buf());
    options.defines = h
        .defines
        .iter()
        .map(|d| match d.split_once('=') {
            Some((name, value)) => Define {
                name: name.to_string(),
                value: Some(value.to_string()),
            },
            None => Define {
                name: d.clone(),
                value: None,
            },
        })
        .collect();
    let pp = preprocess(&mut db, file, &options);
    let tree = parse(&db, &pp, &ParseOptions::default());
    let mut diags: Vec<Diagnostic> = pp
        .diagnostics
        .iter()
        .chain(&tree.diagnostics)
        .cloned()
        .collect();
    if h.elaborate {
        let lib = library(&[Input {
            file,
            pp: &pp,
            parse: &tree,
            library: false,
        }]);
        let mut elab = verilox_elab::Options::default();
        elab.tops.extend(h.top.clone());
        diags.extend(verilox_elab::elaborate(&lib, &elab).diagnostics);
    }
    diags
        .iter()
        .filter(|d| d.severity() == Severity::Error)
        .map(|d| d.render(&db).lines().next().unwrap_or_default().to_string())
        .collect()
}

fn run(path: PathBuf, root: PathBuf, h: &Header) -> Outcome {
    let h = h.clone();
    let (send, recv) = mpsc::channel();
    let should_fail = h.should_fail;
    let spawned = std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(move || {
            let out = std::panic::catch_unwind(|| errors(&path, &root, &h));
            let _ = send.send(out);
        });
    if spawned.is_err() {
        return Outcome::Panic("cannot start a thread".into());
    }
    match recv.recv_timeout(TIMEOUT) {
        Err(_) => Outcome::Timeout,
        Ok(Err(p)) => Outcome::Panic(
            p.downcast_ref::<String>()
                .cloned()
                .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_default(),
        ),
        Ok(Ok(errs)) => match (should_fail, errs.first()) {
            (true, Some(_)) => Outcome::ExpectedFailure,
            (true, None) => Outcome::MissedFailure,
            (false, None) => Outcome::Pass,
            (false, Some(e)) => Outcome::Error(e.clone()),
        },
    }
}

fn sv_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            sv_files(&p, out);
        } else if p.extension().is_some_and(|e| e == "sv" || e == "v") {
            out.push(p);
        }
    }
}

#[test]
#[ignore = "needs a clone of chipsalliance/sv-tests in SV_TESTS"]
fn sv_tests() {
    let Some(clone) = std::env::var_os("SV_TESTS").map(PathBuf::from) else {
        panic!("set SV_TESTS to a clone of chipsalliance/sv-tests");
    };
    let root = clone.join("tests");
    let mut files = Vec::new();
    sv_files(&root, &mut files);
    // Rows: directory, then subset: tests of the UVM library, tests marked
    // unsynthesizable, the rest.
    let mut table: BTreeMap<(String, &str), [usize; 6]> = BTreeMap::new();
    let mut lines = String::new();
    let mut wrong = String::new();
    for path in files {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let h = header(&text);
        if h.name.is_empty() {
            continue;
        }
        let rel = path.strip_prefix(&root).unwrap_or(&path).to_path_buf();
        let dir = rel
            .components()
            .next()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .unwrap_or_default();
        let subset = if h.tags.iter().any(|t| t.starts_with("uvm")) {
            "uvm"
        } else if h.unsynthesizable {
            "unsynth"
        } else {
            "synth"
        };
        let outcome = run(path.clone(), root.clone(), &h);
        table.entry((dir, subset)).or_default()[outcome.column()] += 1;
        let detail = match &outcome {
            Outcome::Error(e) | Outcome::Panic(e) => e.as_str(),
            _ => "",
        };
        if outcome.column() > 1 {
            let slashed = rel.to_string_lossy().replace('\\', "/");
            let _ = writeln!(wrong, "{slashed}\t{}", COLUMNS[outcome.column()]);
        }
        let _ = writeln!(
            lines,
            "{}\t{}\t{}\t{}\t{}",
            rel.display(),
            COLUMNS[outcome.column()],
            h.tags.join(" "),
            subset,
            detail
        );
    }
    let mut report = format!(
        "{:<16} {:<8} {}\n",
        "directory",
        "subset",
        COLUMNS.join(" ")
    );
    let mut totals: BTreeMap<&str, [usize; 6]> = BTreeMap::new();
    for ((dir, subset), counts) in &table {
        let _ = writeln!(report, "{dir:<16} {subset:<8} {counts:?}");
        let t = totals.entry(subset).or_default();
        for (a, b) in t.iter_mut().zip(counts) {
            *a += b;
        }
    }
    for (subset, counts) in &totals {
        let _ = writeln!(report, "{:<16} {subset:<8} {counts:?}", "total");
    }
    println!("{report}");
    if let Some(out) = std::env::var_os("SV_TESTS_OUT") {
        std::fs::write(out, lines).unwrap();
    }
    let Some(known) = std::env::var_os("SV_TESTS_KNOWN") else {
        return;
    };
    if std::env::var_os("SV_TESTS_KNOWN_UPDATE").is_some() {
        std::fs::write(&known, &wrong).unwrap();
        return;
    }
    let expected = std::fs::read_to_string(&known).unwrap().replace('\r', "");
    let was: BTreeSet<&str> = expected.lines().collect();
    let now: BTreeSet<&str> = wrong.lines().collect();
    let new: Vec<&&str> = now.difference(&was).collect();
    let gone: Vec<&&str> = was.difference(&now).collect();
    assert!(
        new.is_empty() && gone.is_empty(),
        "wrong verdicts differ from the known list\nnew: {new:#?}\nno longer wrong: {gone:#?}\n\
         update the list with SV_TESTS_KNOWN_UPDATE=1"
    );
}
