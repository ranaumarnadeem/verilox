//! Real-design corpus checks. Ignored by default; CI runs them with
//! `cargo test -- --ignored` after `scripts/fetch_corpus.sh`.

use verilox_testkit::corpus_root;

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
