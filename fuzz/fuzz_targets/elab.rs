// SPDX-License-Identifier: Apache-2.0
#![no_main]

use libfuzzer_sys::fuzz_target;
use verilox_hir::internal::{library, Input};
use verilox_span::SourceDb;
use verilox_syntax::{parse, preprocess, Options, ParseOptions};

/// Elaborates from every uninstantiated module, black-boxing undefined
/// ones, with and without copying equal instances and
/// without expanding them, then runs the dataflow
/// analysis and both emitters.
fn run(src: &str) -> String {
    let mut db = SourceDb::new();
    let file = db.add("fuzz.sv", src);
    let pp = preprocess(&mut db, file, &Options::default());
    let tree = parse(&db, &pp, &ParseOptions::default());
    let lib = library(&[Input {
        file,
        pp: &pp,
        parse: &tree,
        library: false,
    }]);
    let mut options = verilox_elab::Options::default();
    options.blackbox_unknown = true;
    options.max_instances = Some(1_000);
    let design = verilox_elab::elaborate(&lib, &options);
    let each = verilox_elab::internal::elaborate_each(&lib, &options);
    assert!(
        format!("{design:?}") == format!("{each:?}"),
        "a copied instance differs"
    );
    options.expand = false;
    let modules = verilox_elab::elaborate(&lib, &options);
    let df = verilox_analysis::analyze(&design);
    let loc = |s: verilox_span::Span| format!("{}:{}", s.start, s.end);
    let mut out = verilox_elab::to_text(&design);
    out.push_str(&verilox_elab::to_text(&modules));
    out.push_str(&verilox_codegen::emit_elaborated(&modules, &lib).text);
    out.push_str(&format!("{modules:?}"));
    for (id, _) in modules.instances() {
        let drivers = verilox_analysis::process_drivers(&modules, id);
        out.push_str(&format!("{drivers:?}"));
    }
    out.push_str(&verilox_analysis::to_text(&design, &df, &loc));
    out.push_str(&verilox_analysis::to_json(&design, &df, &loc));
    let fsms = verilox_analysis::state_machines(&design, &df);
    out.push_str(&verilox_analysis::fsm_dot(&design, &fsms));
    let crossings = df.clock_crossings(&design, &[]);
    out.push_str(&format!("{crossings:?}{:?}", df.clock_domains(&[])));
    out.push_str(&verilox_codegen::emit(&tree.syntax()));
    out.push_str(&verilox_codegen::emit_elaborated(&design, &lib).text);
    out.push_str(&format!("{:?}{:?}", design.diagnostics, df.diagnostics));
    out
}

fuzz_target!(|data: &[u8]| {
    let src = String::from_utf8_lossy(data);
    let first = run(&src);
    assert!(first == run(&src), "output differs between two runs");
});
