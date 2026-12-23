// SPDX-License-Identifier: Apache-2.0
//! Real-design corpus checks. Ignored by default; CI runs them with
//! `cargo test -- --ignored` after `scripts/fetch_corpus.sh`.

use std::path::{Path, PathBuf};

use verilox_diag::{Diagnostic, Severity};
use verilox_hir::internal::{library, Input};
use verilox_span::SourceDb;
use verilox_syntax::{parse, preprocess, preprocess_all, Options, ParseOptions};
use verilox_testkit::corpus_root;
use verilox_testkit::invariants::copies_match;
use verilox_testkit::modules::modules_match;

/// Files that must exist after fetching. Paths are relative to `corpus/`.
const REQUIRED: &[&str] = &[
    "picorv32/picorv32.v",
    "ibex/rtl/ibex_pkg.sv",
    "ibex/rtl/ibex_core.sv",
];

#[test]
#[ignore = "needs scripts/fetch_corpus.sh"]
fn corpus_is_fetched() {
    for rel in REQUIRED {
        let p = corpus_root().join(rel);
        assert!(
            p.is_file(),
            "missing {}; run scripts/fetch_corpus.sh",
            p.display()
        );
    }
}

/// Parses `path` and returns its errors, rendered; also checks the
/// round-trip through the syntax tree.
fn parse_errors(path: &Path, include_dirs: &[PathBuf]) -> Vec<String> {
    let mut db = SourceDb::new();
    let Ok(file) = db.load(path) else {
        return vec![format!("cannot read {}", path.display())];
    };
    let mut options = Options::default();
    options.include_dirs = include_dirs.to_vec();
    let pp = preprocess(&mut db, file, &options);
    let tree = parse(&db, &pp, &ParseOptions::default());
    assert_eq!(
        tree.original_text(&pp, file),
        db.file(file).text(),
        "{}: syntax tree does not reprint the file",
        path.display()
    );
    pp.diagnostics
        .iter()
        .chain(&tree.diagnostics)
        .filter(|d| d.severity() == Severity::Error)
        .map(|d| d.render(&db))
        .collect()
}

/// A design to elaborate: sources, library files (`-v`), include
/// directories, tops.
#[derive(Default)]
struct Design {
    sources: Vec<PathBuf>,
    libraries: Vec<PathBuf>,
    include_dirs: Vec<PathBuf>,
    tops: Vec<String>,
    blackbox_unknown: bool,
}

/// Elaborates a design and runs the dataflow analysis. Returns every error
/// and every dataflow warning, rendered, with the number of instances.
fn elab_errors(d: &Design) -> (Vec<String>, usize) {
    let mut db = SourceDb::new();
    let mut files = Vec::new();
    let mut errors = Vec::new();
    for (path, library) in d
        .sources
        .iter()
        .map(|p| (p, false))
        .chain(d.libraries.iter().map(|p| (p, true)))
    {
        match db.load(path) {
            Ok(f) => files.push((f, library)),
            Err(_) => errors.push(format!("cannot read {}", path.display())),
        }
    }
    let mut options = Options::default();
    options.include_dirs = d.include_dirs.clone();
    let ids: Vec<_> = files.iter().map(|&(f, _)| f).collect();
    let pps = preprocess_all(&mut db, &ids, &options);
    let trees: Vec<_> = pps
        .iter()
        .map(|pp| parse(&db, pp, &ParseOptions::default()))
        .collect();
    let inputs: Vec<Input> = files
        .iter()
        .zip(pps.iter().zip(&trees))
        .map(|(&(file, library), (pp, parse))| Input {
            file,
            pp,
            parse,
            library,
        })
        .collect();
    let lib = library(&inputs);
    let mut elab_options = verilox_elab::Options::default();
    elab_options.tops.clone_from(&d.tops);
    elab_options.blackbox_unknown = d.blackbox_unknown;
    if let Err(e) = modules_match(&lib, &elab_options) {
        return (vec![e], 0);
    }
    let design = match copies_match(&lib, &elab_options) {
        Ok(design) => design,
        Err(e) => return (vec![e], 0),
    };
    let all: Vec<&Diagnostic> = pps
        .iter()
        .flat_map(|p| &p.diagnostics)
        .chain(trees.iter().flat_map(|t| &t.diagnostics))
        .chain(&design.diagnostics)
        .collect();
    errors.extend(
        all.into_iter()
            .filter(|d| d.severity() == Severity::Error)
            .map(|d| d.render(&db)),
    );
    let df = verilox_analysis::analyze(&design);
    errors.extend(
        df.diagnostics
            .iter()
            .filter(|d| d.severity() != Severity::Note)
            .map(|d| d.render(&db)),
    );
    let instances = design.instances().len();
    (errors, instances)
}

fn sorted_files(dir: &Path, ext: &str) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == ext))
        .collect();
    files.sort();
    files
}

fn ibex_include_dirs() -> Vec<PathBuf> {
    let ibex = corpus_root().join("ibex");
    vec![
        ibex.join("vendor/lowrisc_ip/ip/prim/rtl"),
        ibex.join("vendor/lowrisc_ip/dv/sv/dv_utils"),
    ]
}

#[test]
#[ignore = "needs scripts/fetch_corpus.sh"]
fn picorv32_parses() {
    let errors = parse_errors(&corpus_root().join("picorv32/picorv32.v"), &[]);
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

#[test]
#[ignore = "needs scripts/fetch_corpus.sh"]
fn ibex_rtl_parses() {
    let files = sorted_files(&corpus_root().join("ibex/rtl"), "sv");
    assert!(files.len() > 20, "too few Ibex files: {}", files.len());
    let include_dirs = ibex_include_dirs();
    let errors: Vec<String> = files
        .iter()
        .flat_map(|f| parse_errors(f, &include_dirs))
        .collect();
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

#[test]
#[ignore = "needs bench/make_netlist.sh"]
fn picorv32_netlist_parses() {
    let netlist = corpus_root().join("netlist/picorv32_netlist.v");
    if !netlist.is_file() {
        eprintln!("skipped: {} not generated", netlist.display());
        return;
    }
    let errors = parse_errors(&netlist, &[]);
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

#[test]
#[ignore = "needs scripts/fetch_corpus.sh"]
fn picorv32_elaborates() {
    let (errors, count) = elab_errors(&Design {
        sources: vec![corpus_root().join("picorv32/picorv32.v")],
        ..Design::default()
    });
    assert!(errors.is_empty(), "{}", errors.join("\n"));
    assert!(count >= 5, "only {count} instances");
}

#[test]
#[ignore = "needs scripts/fetch_corpus.sh"]
fn ibex_top_elaborates() {
    let ibex = corpus_root().join("ibex");
    let rtl = sorted_files(&ibex.join("rtl"), "sv");
    let (packages, rest): (Vec<PathBuf>, Vec<PathBuf>) = rtl
        .into_iter()
        .filter(|p| !p.to_string_lossy().contains("trac"))
        .partition(|p| p.to_string_lossy().ends_with("_pkg.sv"));
    let mut sources = packages;
    sources.extend(rest);
    let mut libraries = sorted_files(&ibex.join("vendor/lowrisc_ip/ip/prim/rtl"), "sv");
    libraries.extend(sorted_files(
        &ibex.join("vendor/lowrisc_ip/ip/prim_generic/rtl"),
        "sv",
    ));
    let (errors, count) = elab_errors(&Design {
        sources,
        libraries,
        include_dirs: ibex_include_dirs(),
        tops: vec!["ibex_top".into()],
        ..Design::default()
    });
    assert!(errors.is_empty(), "{}", errors.join("\n"));
    assert!(count >= 30, "only {count} instances");
}

#[test]
#[ignore = "needs bench/make_netlist.sh"]
fn picorv32_netlist_elaborates() {
    let netlist = corpus_root().join("netlist/picorv32_netlist.v");
    if !netlist.is_file() {
        eprintln!("skipped: {} not generated", netlist.display());
        return;
    }
    let (errors, count) = elab_errors(&Design {
        sources: vec![netlist],
        blackbox_unknown: true,
        ..Design::default()
    });
    assert!(errors.is_empty(), "{}", errors.join("\n"));
    assert!(count > 1000, "only {count} instances");
}
