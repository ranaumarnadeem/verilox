// SPDX-License-Identifier: Apache-2.0
#![no_main]

use std::fmt::Write;

use libfuzzer_sys::fuzz_target;
use verilox_span::SourceDb;
use verilox_syntax::{parse, preprocess, Options, ParseOptions, SyntaxNode};

/// The tree's shape, linear in its size; `{:#?}` indents by depth.
fn dump(node: &SyntaxNode, out: &mut String) {
    let _ = write!(out, "({:?}@{:?}", node.kind(), node.text_range());
    for child in node.children_with_tokens() {
        if let Some(n) = child.as_node() {
            dump(n, out);
        } else if let Some(t) = child.as_token() {
            let _ = write!(out, " {:?}@{:?}", t.kind(), t.text_range());
        }
    }
    out.push(')');
}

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
        let mut options = ParseOptions::default();
        options.strict = strict;
        let tree = parse(&db, &pp, &options);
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
        dump(&tree.syntax(), &mut out);
        let _ = writeln!(out, "\n{:?}", tree.diagnostics);
    }
    out
}

fuzz_target!(|data: &[u8]| {
    let src = String::from_utf8_lossy(data);
    let first = run(&src);
    assert!(first == run(&src), "output differs between two runs");
});
