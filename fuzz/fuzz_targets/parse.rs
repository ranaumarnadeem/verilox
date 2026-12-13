// SPDX-License-Identifier: Apache-2.0
#![no_main]

use libfuzzer_sys::fuzz_target;
use verilox_span::SourceDb;
use verilox_syntax::{parse, preprocess, Options, ParseOptions};

fn run(src: &str) -> String {
    let mut db = SourceDb::new();
    let file = db.add("fuzz.sv", src);
    let pp = preprocess(&mut db, file, &Options::default());
    assert_eq!(
        pp.original_text(&db, file),
        src,
        "preprocessed stream does not rebuild the input"
    );
    let stream: String = pp.tokens.iter().map(|t| db.text(t.span)).collect();
    let mut out = String::new();
    for strict in [false, true] {
        let tree = parse(&db, &pp, &ParseOptions { strict });
        assert_eq!(
            tree.original_text(&pp, file),
            src,
            "syntax tree does not rebuild the input (strict: {strict})"
        );
        assert_eq!(
            tree.syntax().to_string(),
            stream,
            "syntax tree text differs from the token stream (strict: {strict})"
        );
        out = format!("{out}{:#?}\n{:?}\n", tree.syntax(), tree.diagnostics);
    }
    out
}

fuzz_target!(|data: &[u8]| {
    let src = String::from_utf8_lossy(data);
    let first = run(&src);
    assert!(first == run(&src), "output differs between two runs");
});
