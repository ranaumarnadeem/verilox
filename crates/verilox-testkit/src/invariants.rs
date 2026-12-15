// SPDX-License-Identifier: Apache-2.0
//! Invariants checked on every active fixture, independent of snapshots.
//!
//! Snapshots only prove that output did not change. These checks prove
//! properties that must always hold, whatever the output is:
//!
//! | Invariant | Applies to |
//! |---|---|
//! | [`no_panic`] | every stage |
//! | [`deterministic`] | every stage |
//! | [`round_trip`] | lex (token concat), parse (CST print), codegen `roundtrip_*` |
//! | [`spans_in_bounds`] | lex, parse, and every diagnostic |
//! | [`parallel_matches_serial`] | every stage, whole fixture set at once |
//! | [`crate::check_diagnostics`] | every stage |
//! | [`copies_match`] | designs of elab, dataflow and codegen |

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::thread;

use crate::{discover, Fixture, Stage};

/// A diagnostic as rendered into snapshots.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Diag {
    /// File name when the diagnostic is not in the fixture itself.
    pub file: Option<String>,
    /// 1-based line.
    pub line: u32,
    /// 1-based column.
    pub col: u32,
    /// Code such as `W-VERIF-SKIP`.
    pub code: String,
    /// Message text.
    pub message: String,
    /// Notes, each already rendered with its location.
    pub notes: Vec<String>,
}

/// Renders the standard snapshot body. Diagnostics are sorted by position
/// so that snapshot diffs do not depend on emission order.
pub fn render(diags: &[Diag], body: &str) -> String {
    let mut sorted = diags.to_vec();
    sorted.sort();
    let mut out = String::from("== diagnostics ==\n");
    if sorted.is_empty() {
        out.push_str("(none)\n");
    }
    for d in &sorted {
        let file = d
            .file
            .as_deref()
            .map(|f| format!("{f}:"))
            .unwrap_or_default();
        out.push_str(&format!(
            "{} {file}{}:{} {}\n",
            d.code, d.line, d.col, d.message
        ));
        for note in &d.notes {
            out.push_str(&format!("  note: {note}\n"));
        }
    }
    out.push_str("== output ==\n");
    out.push_str(body);
    if !body.ends_with('\n') {
        out.push('\n');
    }
    out
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "non-string panic payload".to_string()
    }
}

/// Runs `f`, turning a panic into an error that names the fixture.
pub fn no_panic<T>(fx: &Fixture, f: impl FnOnce() -> T) -> Result<T, String> {
    catch_unwind(AssertUnwindSafe(f))
        .map_err(|p| format!("{}: panicked: {}", fx.path.display(), panic_message(&*p)))
}

/// Runs `f` twice and requires identical output.
pub fn deterministic(fx: &Fixture, f: impl Fn(&Fixture) -> String) -> Result<(), String> {
    let a = no_panic(fx, || f(fx))?;
    let b = no_panic(fx, || f(fx))?;
    if a == b {
        Ok(())
    } else {
        Err(format!(
            "{}: output differs between two runs\n{}",
            fx.path.display(),
            first_difference(&a, &b)
        ))
    }
}

/// Requires `printed` to equal the fixture source byte for byte.
pub fn round_trip(fx: &Fixture, printed: &str) -> Result<(), String> {
    if printed == fx.source {
        Ok(())
    } else {
        Err(format!(
            "{}: round-trip mismatch\n{}",
            fx.path.display(),
            first_difference(&fx.source, printed)
        ))
    }
}

/// Requires every byte span `(start, end)` to lie inside the source and on
/// UTF-8 character boundaries.
pub fn spans_in_bounds(fx: &Fixture, spans: &[(usize, usize)]) -> Result<(), String> {
    let src = &fx.source;
    for &(start, end) in spans {
        if start > end || end > src.len() {
            return Err(format!(
                "{}: span {start}..{end} outside source of {} bytes",
                fx.path.display(),
                src.len()
            ));
        }
        if !src.is_char_boundary(start) || !src.is_char_boundary(end) {
            return Err(format!(
                "{}: span {start}..{end} splits a UTF-8 character",
                fx.path.display()
            ));
        }
    }
    Ok(())
}

/// Runs `f` over all fixtures serially, then again on several threads at once,
/// and requires identical results. Catches hidden global state.
pub fn parallel_matches_serial(
    fixtures: &[Fixture],
    f: impl Fn(&Fixture) -> String + Sync,
) -> Result<(), String> {
    let serial: Vec<String> = fixtures.iter().map(&f).collect();
    let threads = thread::available_parallelism().map_or(4, |n| n.get().max(2));
    let mut parallel = vec![String::new(); fixtures.len()];

    thread::scope(|scope| {
        let f = &f;
        let handles: Vec<_> = (0..threads)
            .map(|t| {
                scope.spawn(move || {
                    fixtures
                        .iter()
                        .enumerate()
                        .skip(t)
                        .step_by(threads)
                        .map(|(i, fx)| (i, f(fx)))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        for h in handles {
            if let Ok(results) = h.join() {
                for (i, out) in results {
                    parallel[i] = out;
                }
            }
        }
    });

    for (i, fx) in fixtures.iter().enumerate() {
        if serial[i] != parallel[i] {
            return Err(format!(
                "{}: parallel output differs from serial\n{}",
                fx.path.display(),
                first_difference(&serial[i], &parallel[i])
            ));
        }
    }
    Ok(())
}

/// Runs `check` on every active fixture of `stage` and collects failures.
pub fn for_each_active(
    stage: Stage,
    mut check: impl FnMut(&Fixture) -> Result<(), String>,
) -> Vec<String> {
    let (fixtures, mut problems) = discover(stage);
    for fx in fixtures.iter().filter(|f| f.is_active()) {
        if let Err(e) = check(fx) {
            problems.push(e);
        }
    }
    problems
}

/// Elaborates with and without copying equal instances; both must give the
/// same design.
pub fn copies_match(
    lib: &verilox_hir::Library,
    options: &verilox_elab::Options,
) -> Result<verilox_elab::Design, String> {
    let design = verilox_elab::elaborate(lib, options);
    let each = verilox_elab::internal::elaborate_each(lib, options);
    let pairs = each.instances().zip(design.instances());
    for ((_, a), (_, b)) in pairs {
        let (a, b) = (format!("{a:#?}"), format!("{b:#?}"));
        if a != b {
            return Err(format!("{}\n{a}\n{b}", first_difference(&a, &b)));
        }
    }
    let rest = |d: &verilox_elab::Design| {
        format!("{} {:?} {:?}", d.instances().len(), d.tops, d.diagnostics)
    };
    let (a, b) = (rest(&each), rest(&design));
    if a != b {
        return Err(format!("{}\n{a}\n{b}", first_difference(&a, &b)));
    }
    Ok(design)
}

/// Describes the first position where `a` and `b` differ.
pub fn first_difference(a: &str, b: &str) -> String {
    let mut line = 1;
    let mut col = 1;
    for (ca, cb) in a.chars().zip(b.chars()) {
        if ca != cb {
            return format!("  first difference at {line}:{col}: expected {ca:?}, got {cb:?}");
        }
        if ca == '\n' {
            line += 1;
            col = 1;
        } else {
            col += 1;
        }
    }
    format!(
        "  identical for {} chars, then lengths differ ({} vs {})",
        a.chars().count().min(b.chars().count()),
        a.len(),
        b.len()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn fx(src: &str) -> Fixture {
        Fixture::from_source("t", src).unwrap()
    }

    const SRC: &str = "// @test: parse\n// @desc: x\nmodule m; endmodule\n";

    #[test]
    fn render_sorts_and_formats() {
        let d = |line, code: &str| Diag {
            line,
            col: 1,
            code: code.into(),
            message: "m".into(),
            ..Diag::default()
        };
        let mut other = d(1, "E-C");
        other.file = Some("inc/a.svh".into());
        other.notes = vec!["3:4 here".into()];
        let out = render(&[d(9, "W-B"), other, d(2, "E-A")], "body");
        assert_eq!(
            out,
            "== diagnostics ==\nE-A 2:1 m\nW-B 9:1 m\nE-C inc/a.svh:1:1 m\n  note: 3:4 here\n== output ==\nbody\n"
        );
        assert!(render(&[], "x\n").contains("(none)"));
    }

    #[test]
    fn no_panic_catches() {
        let f = fx(SRC);
        assert_eq!(no_panic(&f, || 3).unwrap(), 3);
        let e = no_panic(&f, || -> i32 { panic!("boom") }).unwrap_err();
        assert!(e.contains("boom"));
    }

    #[test]
    fn determinism_detects_state() {
        let f = fx(SRC);
        assert!(deterministic(&f, |x| x.source.len().to_string()).is_ok());
        let n = AtomicUsize::new(0);
        let e = deterministic(&f, |_| n.fetch_add(1, Ordering::SeqCst).to_string()).unwrap_err();
        assert!(e.contains("differs between two runs"));
    }

    #[test]
    fn round_trip_reports_position() {
        let f = fx(SRC);
        assert!(round_trip(&f, SRC).is_ok());
        let bad = SRC.replace("module m", "module n");
        let e = round_trip(&f, &bad).unwrap_err();
        assert!(e.contains("3:8"), "{e}");
    }

    #[test]
    fn spans_checked() {
        let f = fx("// @test: parse\n// @desc: é\nmodule m; endmodule\n");
        assert!(spans_in_bounds(&f, &[(0, 2), (0, f.source.len())]).is_ok());
        assert!(spans_in_bounds(&f, &[(0, f.source.len() + 1)]).is_err());
        assert!(spans_in_bounds(&f, &[(5, 4)]).is_err());
        let e_pos = f.source.find('é').unwrap();
        assert!(spans_in_bounds(&f, &[(e_pos + 1, e_pos + 2)]).is_err());
    }

    #[test]
    fn parallel_vs_serial() {
        let fixtures: Vec<_> = (0..16).map(|i| fx(&format!("{SRC}// {i}\n"))).collect();
        assert!(parallel_matches_serial(&fixtures, |f| f.source.clone()).is_ok());
        let main = thread::current().id();
        let e =
            parallel_matches_serial(&fixtures, |_| (thread::current().id() == main).to_string());
        assert!(e.is_err());
    }
}
