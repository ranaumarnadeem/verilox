// SPDX-License-Identifier: Apache-2.0
#![no_main]

use libfuzzer_sys::fuzz_target;
use verilox_span::SourceDb;
use verilox_syntax::internal::lex;
use verilox_syntax::KeywordVersion;

fuzz_target!(|data: &[u8]| {
    let src = String::from_utf8_lossy(data);
    let mut db = SourceDb::new();
    let file = db.add("fuzz.sv", src.as_ref());
    let text = db.file(file).text();

    let first = lex(text, file, KeywordVersion::default());
    let rebuilt: String = first.tokens.iter().map(|t| db.text(t.span)).collect();
    assert_eq!(rebuilt, src, "lexed tokens do not concatenate to the input");

    let second = lex(text, file, KeywordVersion::default());
    assert_eq!(
        first.tokens, second.tokens,
        "tokens differ between two runs"
    );
    assert_eq!(
        first.diagnostics, second.diagnostics,
        "diagnostics differ between two runs"
    );
});
