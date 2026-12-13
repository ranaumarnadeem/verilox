// SPDX-License-Identifier: Apache-2.0
#![no_main]

use libfuzzer_sys::fuzz_target;
use verilox_span::SourceDb;
use verilox_syntax::{preprocess, Options};

fn run(src: &str) -> String {
    let mut db = SourceDb::new();
    let file = db.add("fuzz.sv", src);
    let pp = preprocess(&mut db, file, &Options::default());
    assert_eq!(
        pp.original_text(&db, file),
        src,
        "preprocessed stream does not rebuild the input"
    );
    format!(
        "{:?}\n{:?}\n{:?}\n{:?}",
        pp.tokens, pp.expansions, pp.events, pp.diagnostics
    )
}

fuzz_target!(|data: &[u8]| {
    let src = String::from_utf8_lossy(data);
    let first = run(&src);
    assert!(first == run(&src), "output differs between two runs");
});
