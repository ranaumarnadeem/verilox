// SPDX-License-Identifier: Apache-2.0
//! Emitted Verilog is valid and means the same: it parses without errors,
//! and normalized output elaborates to the same design as its source.

use std::path::{Path, PathBuf};

use verilox_diag::{has_errors, Diagnostic};
use verilox_hir::{Input, Library};
use verilox_span::SourceDb;
use verilox_syntax::{parse, preprocess, Options, ParseOptions};
use verilox_testkit::{corpus_root, discover, Stage};

/// A compiled set of sources.
struct Compiled {
    errors: Vec<String>,
    json: String,
    emitted: String,
    elaborated: String,
}

/// Parses and elaborates `(name, text)` sources from top `top`; returns the
/// errors, the elaboration JSON, the normalized emission of every file and
/// the elaborated emission.
fn compile(files: &[(String, String)], top: Option<&str>, include: &[PathBuf]) -> Compiled {
    let mut db = SourceDb::new();
    let ids: Vec<_> = files
        .iter()
        .map(|(n, t)| db.add(n.clone(), t.clone()))
        .collect();
    let options = Options {
        include_dirs: include.to_vec(),
        ..Options::default()
    };
    let pps: Vec<_> = ids
        .iter()
        .map(|&f| preprocess(&mut db, f, &options))
        .collect();
    let trees: Vec<_> = pps
        .iter()
        .map(|pp| parse(&db, pp, &ParseOptions::default()))
        .collect();
    let inputs: Vec<Input> = ids
        .iter()
        .zip(pps.iter().zip(&trees))
        .map(|(&file, (pp, parse))| Input {
            file,
            pp,
            parse,
            library: false,
        })
        .collect();
    let lib = Library::build(&inputs);
    let design = verilox_elab::elaborate(
        &lib,
        &verilox_elab::Options {
            tops: top.map(|t| vec![t.to_string()]).unwrap_or_default(),
            blackbox_unknown: false,
            max_instances: None,
        },
    );
    let mut all: Vec<Diagnostic> = pps.iter().flat_map(|p| p.diagnostics.clone()).collect();
    all.extend(trees.iter().flat_map(|t| t.diagnostics.clone()));
    all.extend(design.diagnostics.iter().cloned());
    let errors = if has_errors(&all) {
        all.iter()
            .filter(|d| d.severity() == verilox_diag::Severity::Error)
            .map(|d| d.render(&db))
            .collect()
    } else {
        Vec::new()
    };
    let emitted = trees
        .iter()
        .map(|t| verilox_codegen::emit(&t.syntax()))
        .collect::<Vec<_>>()
        .join("\n");
    Compiled {
        errors,
        json: verilox_elab::to_json(&design),
        emitted,
        elaborated: verilox_codegen::emit_elaborated(&design, &lib),
    }
}

fn check_round(
    name: &str,
    files: &[(String, String)],
    top: Option<&str>,
    include: &[PathBuf],
) -> Vec<String> {
    let mut problems = Vec::new();
    let first = compile(files, top, include);
    if !first.errors.is_empty() {
        return vec![format!(
            "{name}: source has errors: {}",
            first.errors.join("; ")
        )];
    }
    let again = compile(
        &[(format!("{name}.emitted.sv"), first.emitted.clone())],
        top,
        include,
    );
    if !again.errors.is_empty() {
        problems.push(format!(
            "{name}: normalized output has errors: {}",
            again.errors.join("; ")
        ));
    } else if again.json != first.json {
        problems.push(format!("{name}: normalized output elaborates differently"));
    }
    let flat = compile(
        &[(format!("{name}.elab.sv"), first.elaborated.clone())],
        top,
        include,
    );
    if !flat.errors.is_empty() {
        problems.push(format!(
            "{name}: elaborated output has errors: {}",
            flat.errors.join("; ")
        ));
    }
    problems
}

#[test]
fn emitted_fixtures_reparse_and_elaborate_the_same() {
    let (fixtures, errors) = discover(Stage::Codegen);
    assert!(errors.is_empty(), "{errors:?}");
    let mut problems = Vec::new();
    for fx in fixtures.iter().filter(|f| f.name.starts_with("emit_")) {
        let files = vec![(fx.name.clone(), fx.source.clone())];
        problems.extend(check_round(
            &fx.name,
            &files,
            fx.directives.top.as_deref(),
            &[],
        ));
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

fn read(path: &Path) -> (String, String) {
    (
        path.display().to_string(),
        std::fs::read_to_string(path).unwrap_or_default(),
    )
}

fn sorted(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "sv"))
        .collect();
    v.sort();
    v
}

#[test]
#[ignore = "needs scripts/fetch_corpus.sh"]
fn ibex_emits_equivalent_source() {
    let ibex = corpus_root().join("ibex");
    let prim = ibex.join("vendor/lowrisc_ip/ip/prim/rtl");
    let rtl: Vec<PathBuf> = sorted(&ibex.join("rtl"))
        .into_iter()
        .filter(|p| !p.to_string_lossy().contains("trac"))
        .collect();
    let (mut paths, rest): (Vec<PathBuf>, Vec<PathBuf>) = rtl
        .into_iter()
        .partition(|p| p.to_string_lossy().ends_with("_pkg.sv"));
    paths.extend(rest);
    paths.extend(sorted(&prim));
    paths.extend(sorted(&ibex.join("vendor/lowrisc_ip/ip/prim_generic/rtl")));
    let files: Vec<(String, String)> = paths.iter().map(|p| read(p)).collect();
    let include = vec![prim, ibex.join("vendor/lowrisc_ip/dv/sv/dv_utils")];
    let problems = check_round("ibex", &files, Some("ibex_top"), &include);
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
#[ignore = "needs scripts/fetch_corpus.sh"]
fn picorv32_emits_equivalent_source() {
    let files = vec![read(&corpus_root().join("picorv32/picorv32.v"))];
    let problems = check_round("picorv32", &files, Some("picorv32"), &[]);
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}
