// SPDX-License-Identifier: Apache-2.0
//! Fixture-driven test harness for verilox. Fixture format:
//! `tests/fixtures/README.md`.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

pub mod catalogue;
pub mod invariants;
pub mod modules;
pub mod pipeline;

/// Fixtures whose phase is above this are validated but not run.
pub const CURRENT_PHASE: u8 = 3;

/// Stages whose fixtures run; fixtures of other stages are validated only.
pub const ACTIVE_STAGES: &[Stage] = &[
    Stage::Preprocess,
    Stage::Lex,
    Stage::Parse,
    Stage::Elab,
    Stage::Dataflow,
    Stage::Codegen,
];

/// Hard upper bound on fixture length. Fixtures should test one feature.
pub const MAX_FIXTURE_LINES: usize = 80;

/// The pipeline stage a fixture exercises. Matches the fixture directory name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Stage {
    /// Preprocessor output (macro expansion, conditionals, includes).
    Preprocess,
    /// Token stream.
    Lex,
    /// Concrete syntax tree.
    Parse,
    /// Elaborated design (hierarchy, parameters, widths).
    Elab,
    /// Drivers, loads and cones.
    Dataflow,
    /// Emitted Verilog.
    Codegen,
}

impl Stage {
    /// All stages in pipeline order.
    pub const ALL: [Stage; 6] = [
        Stage::Preprocess,
        Stage::Lex,
        Stage::Parse,
        Stage::Elab,
        Stage::Dataflow,
        Stage::Codegen,
    ];

    /// Directory name under `tests/fixtures/`, also the `@test` value.
    pub fn dir_name(self) -> &'static str {
        match self {
            Stage::Preprocess => "preprocess",
            Stage::Lex => "lex",
            Stage::Parse => "parse",
            Stage::Elab => "elab",
            Stage::Dataflow => "dataflow",
            Stage::Codegen => "codegen",
        }
    }

    /// Phase of a fixture of this stage that has no `@phase`.
    pub fn first_phase(self) -> u8 {
        match self {
            Stage::Preprocess | Stage::Lex | Stage::Parse => 1,
            Stage::Elab => 2,
            Stage::Dataflow | Stage::Codegen => 3,
        }
    }

    fn from_name(s: &str) -> Option<Stage> {
        Stage::ALL.into_iter().find(|st| st.dir_name() == s)
    }
}

impl fmt::Display for Stage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.dir_name())
    }
}

/// Expected overall outcome of running a fixture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Expect {
    /// No errors or warnings (notes allowed).
    Ok,
    /// At least one warning, no errors.
    Warning,
    /// At least one error.
    Error,
}

/// A `` `define`` passed to the preprocessor, as in `+define+NAME=VALUE`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Define {
    /// Macro name.
    pub name: String,
    /// Macro body, `None` for a bare define.
    pub value: Option<String>,
}

/// Parsed directive header of a fixture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Directives {
    /// Stage under test (`@test`).
    pub stage: Stage,
    /// One-line description (`@desc`).
    pub desc: String,
    /// Expected outcome (`@expect`, default `ok`).
    pub expect: Expect,
    /// Expected diagnostic codes (`@diag`, repeatable).
    pub diags: Vec<String>,
    /// Top module for elaboration (`@top`).
    pub top: Option<String>,
    /// Preprocessor defines (`@define`, repeatable).
    pub defines: Vec<Define>,
    /// Include directories relative to the fixture (`@include`, repeatable).
    pub include_dirs: Vec<String>,
    /// Cell library files relative to the fixture, used like `-v`
    /// (`@library`, repeatable).
    pub library_files: Vec<String>,
    /// Phase in which the fixture becomes active (`@phase`).
    pub phase: u8,
    /// Run in strict mode (`@strict`).
    pub strict: bool,
    /// Treat undefined modules as black-box cells (`@blackbox`).
    pub blackbox: bool,
    /// Do not expand instances (`@unexpanded`).
    pub unexpanded: bool,
    /// Bits held at a value for the dataflow (`@constant`, repeatable).
    pub constants: Vec<(String, u64)>,
    /// Clocks that are the same (`@same`, repeatable, comma-separated).
    pub same: Vec<Vec<String>>,
    /// Scan output whose chain to follow (`@scan`).
    pub scan: Option<String>,
    /// LRM clauses (IEEE 1800-2023) or `VLX-*` tags covered (`@lrm`, repeatable,
    /// comma-separated).
    pub lrm: Vec<String>,
}

/// A problem in a fixture's directive header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectiveError {
    /// 1-based line number, 0 when the problem is not tied to a line.
    pub line: usize,
    /// Human-readable description.
    pub message: String,
}

impl fmt::Display for DirectiveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.line == 0 {
            write!(f, "{}", self.message)
        } else {
            write!(f, "line {}: {}", self.line, self.message)
        }
    }
}

impl std::error::Error for DirectiveError {}

fn err(line: usize, message: impl Into<String>) -> DirectiveError {
    DirectiveError {
        line,
        message: message.into(),
    }
}

/// Returns true if `code` is a well-formed diagnostic code such as
/// `E-UNDECLARED` or `W-VERIF-SKIP`.
pub fn is_valid_diag_code(code: &str) -> bool {
    let Some((prefix, rest)) = code.split_once('-') else {
        return false;
    };
    matches!(prefix, "E" | "W" | "N")
        && !rest.is_empty()
        && rest.split('-').all(|part| {
            !part.is_empty()
                && part
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        })
}

/// Returns true if `r` is an LRM clause number (`11.6`, `22.5.1`) or a
/// verilox tag (`VLX-NETLIST`).
pub fn is_valid_lrm_ref(r: &str) -> bool {
    if let Some(tag) = r.strip_prefix("VLX-") {
        return !tag.is_empty()
            && tag
                .split('-')
                .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_uppercase()));
    }
    !r.is_empty()
        && r.split('.')
            .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
}

/// Parses the directive header at the top of a fixture source.
///
/// The header is the run of leading lines that are blank or start with `//`.
/// Lines of the form `// @key` or `// @key: value` are directives; other
/// comment lines are free text.
pub fn parse_directives(source: &str) -> Result<Directives, DirectiveError> {
    let mut stage = None;
    let mut desc = None;
    let mut expect = None;
    let mut top = None;
    let mut phase = None;
    let mut strict = false;
    let mut blackbox = false;
    let mut unexpanded = false;
    let mut constants = Vec::new();
    let mut same = Vec::new();
    let mut scan = None;
    let mut lrm = Vec::new();
    let mut diags = Vec::new();
    let mut defines = Vec::new();
    let mut include_dirs = Vec::new();
    let mut library_files = Vec::new();

    for (idx, raw) in source.lines().enumerate() {
        let line_no = idx + 1;
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let Some(comment) = line.strip_prefix("//") else {
            break; // end of header
        };
        let Some(directive) = comment.trim().strip_prefix('@') else {
            continue; // free-text comment
        };
        let (key, value) = match directive.split_once(':') {
            Some((k, v)) => (k.trim(), Some(v.trim())),
            None => (directive.trim(), None),
        };
        let need_value = |v: Option<&str>| match v {
            Some(v) if !v.is_empty() => Ok(v.to_string()),
            _ => Err(err(line_no, format!("@{key} needs a value"))),
        };
        let dup = |key: &str| err(line_no, format!("duplicate @{key}"));

        match key {
            "test" => {
                let v = need_value(value)?;
                let st = Stage::from_name(&v)
                    .ok_or_else(|| err(line_no, format!("unknown stage '{v}'")))?;
                if stage.replace(st).is_some() {
                    return Err(dup(key));
                }
            }
            "desc" => {
                if desc.replace(need_value(value)?).is_some() {
                    return Err(dup(key));
                }
            }
            "expect" => {
                let e = match need_value(value)?.as_str() {
                    "ok" => Expect::Ok,
                    "warning" => Expect::Warning,
                    "error" => Expect::Error,
                    other => {
                        return Err(err(
                            line_no,
                            format!("@expect must be ok, warning or error, got '{other}'"),
                        ))
                    }
                };
                if expect.replace(e).is_some() {
                    return Err(dup(key));
                }
            }
            "diag" => {
                let code = need_value(value)?;
                if !is_valid_diag_code(&code) {
                    return Err(err(line_no, format!("malformed diagnostic code '{code}'")));
                }
                diags.push(code);
            }
            "top" => {
                if top.replace(need_value(value)?).is_some() {
                    return Err(dup(key));
                }
            }
            "define" => {
                let v = need_value(value)?;
                let def = match v.split_once('=') {
                    Some((n, val)) => Define {
                        name: n.trim().to_string(),
                        value: Some(val.trim().to_string()),
                    },
                    None => Define {
                        name: v,
                        value: None,
                    },
                };
                defines.push(def);
            }
            "constant" => {
                let v = need_value(value)?;
                let pair = v.split_once('=').and_then(|(name, value)| {
                    Some((name.trim().to_string(), value.trim().parse().ok()?))
                });
                constants.push(pair.ok_or_else(|| {
                    err(line_no, format!("@constant must be NAME=NUMBER, got '{v}'"))
                })?);
            }
            "same" => {
                let names = need_value(value)?;
                same.push(names.split(',').map(|n| n.trim().to_string()).collect());
            }
            "scan" => {
                if scan.replace(need_value(value)?).is_some() {
                    return Err(dup(key));
                }
            }
            "include" => include_dirs.push(need_value(value)?),
            "library" => library_files.push(need_value(value)?),
            "phase" => {
                let v = need_value(value)?;
                let p: u8 = v
                    .parse()
                    .map_err(|_| err(line_no, format!("@phase must be a number, got '{v}'")))?;
                if phase.replace(p).is_some() {
                    return Err(dup(key));
                }
            }
            "strict" => {
                if value.is_some() {
                    return Err(err(line_no, "@strict takes no value"));
                }
                strict = true;
            }
            "lrm" => {
                for item in need_value(value)?.split(',') {
                    let item = item.trim().to_string();
                    if !is_valid_lrm_ref(&item) {
                        return Err(err(
                            line_no,
                            format!(
                                "malformed @lrm '{item}': use a clause like 22.5.1 or a VLX-TAG"
                            ),
                        ));
                    }
                    lrm.push(item);
                }
            }
            "blackbox" => {
                if value.is_some() {
                    return Err(err(line_no, "@blackbox takes no value"));
                }
                blackbox = true;
            }
            "unexpanded" => {
                if value.is_some() {
                    return Err(err(line_no, "@unexpanded takes no value"));
                }
                unexpanded = true;
            }
            other => return Err(err(line_no, format!("unknown directive @{other}"))),
        }
    }

    let stage = stage.ok_or_else(|| err(0, "missing @test"))?;
    let desc = desc.ok_or_else(|| err(0, "missing @desc"))?;
    let expect = expect.unwrap_or(Expect::Ok);
    let phase = phase.unwrap_or_else(|| stage.first_phase());

    if phase < stage.first_phase() {
        return Err(err(
            0,
            format!(
                "@phase {phase} is earlier than the first phase of stage '{stage}' ({})",
                stage.first_phase()
            ),
        ));
    }

    let has = |p: char| diags.iter().any(|d| d.starts_with(p));
    match expect {
        Expect::Ok if has('E') || has('W') => {
            return Err(err(0, "@expect: ok cannot list E- or W- diagnostics"));
        }
        Expect::Warning if !has('W') || has('E') => {
            return Err(err(
                0,
                "@expect: warning needs at least one W- code and no E- codes",
            ));
        }
        Expect::Error if !has('E') => {
            return Err(err(0, "@expect: error needs at least one E- code"));
        }
        _ => {}
    }

    Ok(Directives {
        stage,
        desc,
        expect,
        diags,
        top,
        defines,
        include_dirs,
        library_files,
        phase,
        strict,
        blackbox,
        unexpanded,
        constants,
        same,
        scan,
        lrm,
    })
}

/// A fixture file together with its parsed header.
#[derive(Debug, Clone)]
pub struct Fixture {
    /// Absolute path to the fixture file.
    pub path: PathBuf,
    /// File stem, used as the snapshot name.
    pub name: String,
    /// Full file contents, header included.
    pub source: String,
    /// Parsed header.
    pub directives: Directives,
}

impl Fixture {
    /// Builds an in-memory fixture, for harness self-tests.
    pub fn from_source(name: &str, source: &str) -> Result<Fixture, DirectiveError> {
        Ok(Fixture {
            path: PathBuf::from(format!("<memory>/{name}.sv")),
            name: name.to_string(),
            source: source.to_string(),
            directives: parse_directives(source)?,
        })
    }

    /// Whether the fixture runs: its stage is in [`ACTIVE_STAGES`] and its
    /// phase is at most [`CURRENT_PHASE`].
    pub fn is_active(&self) -> bool {
        self.directives.phase <= CURRENT_PHASE && ACTIVE_STAGES.contains(&self.directives.stage)
    }

    /// Include directories resolved against the fixture's directory.
    pub fn include_paths(&self) -> Vec<PathBuf> {
        let base = self.path.parent().unwrap_or(Path::new("."));
        self.directives
            .include_dirs
            .iter()
            .map(|d| base.join(d))
            .collect()
    }

    /// Cell library files resolved against the fixture's directory.
    pub fn library_paths(&self) -> Vec<PathBuf> {
        let base = self.path.parent().unwrap_or(Path::new("."));
        self.directives
            .library_files
            .iter()
            .map(|f| base.join(f))
            .collect()
    }
}

/// Workspace root, derived from this crate's location.
pub fn workspace_root() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    root.canonicalize().unwrap_or(root)
}

/// `tests/fixtures` at the workspace root.
pub fn fixtures_root() -> PathBuf {
    workspace_root().join("tests/fixtures")
}

/// `tests/snapshots` at the workspace root.
pub fn snapshots_root() -> PathBuf {
    workspace_root().join("tests/snapshots")
}

/// `TESTING.md` at the workspace root: the test-case catalogue.
pub fn testing_md() -> PathBuf {
    workspace_root().join("TESTING.md")
}

/// `corpus/` at the workspace root (third-party designs, git-ignored).
pub fn corpus_root() -> PathBuf {
    workspace_root().join("corpus")
}

fn is_fixture_file(path: &Path) -> bool {
    path.is_file()
        && matches!(
            path.extension().and_then(|e| e.to_str()),
            Some("v") | Some("sv")
        )
}

/// Loads every fixture of one stage. Only files directly in the stage
/// directory count; subdirectories and `.svh` files are support files.
///
/// Returns the fixtures that loaded and a list of `path: problem` strings.
pub fn discover(stage: Stage) -> (Vec<Fixture>, Vec<String>) {
    let dir = fixtures_root().join(stage.dir_name());
    let mut fixtures = Vec::new();
    let mut problems = Vec::new();

    let entries = match fs::read_dir(&dir) {
        Ok(e) => e,
        Err(e) => {
            problems.push(format!("{}: {e}", dir.display()));
            return (fixtures, problems);
        }
    };

    let mut paths: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| is_fixture_file(p))
        .collect();
    paths.sort();

    for path in paths {
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_string();
        let source = match fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) => {
                problems.push(format!("{}: {e}", path.display()));
                continue;
            }
        };
        match parse_directives(&source) {
            Ok(directives) => fixtures.push(Fixture {
                path,
                name,
                source,
                directives,
            }),
            Err(e) => problems.push(format!("{}: {e}", path.display())),
        }
    }
    (fixtures, problems)
}

/// Result of [`run_stage`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct RunSummary {
    /// Fixtures executed and snapshot-checked.
    pub ran: usize,
    /// Fixtures skipped because they are not active.
    pub skipped: usize,
}

/// Runs `render` on every active fixture of `stage` and checks its output
/// against the snapshot in `tests/snapshots/<stage>/<name>.snap`.
///
/// `render` returns the text to snapshot: a CST dump, an elaboration dump,
/// emitted Verilog, and so on. It should include the diagnostic codes it
/// produced so that diagnostic changes show up in snapshot diffs; use
/// [`check_diagnostics`] to compare them against the header.
pub fn run_stage(stage: Stage, mut render: impl FnMut(&Fixture) -> String) -> RunSummary {
    let (fixtures, problems) = discover(stage);
    assert!(
        problems.is_empty(),
        "invalid fixtures:\n{}",
        problems.join("\n")
    );

    let mut summary = RunSummary::default();
    for fx in &fixtures {
        if !fx.is_active() {
            summary.skipped += 1;
            continue;
        }
        let output = render(fx);
        let mut settings = insta::Settings::clone_current();
        settings.set_snapshot_path(snapshots_root().join(stage.dir_name()));
        settings.set_prepend_module_to_snapshot(false);
        settings.set_description(fx.directives.desc.clone());
        settings.set_input_file(&fx.path);
        settings.set_omit_expression(true);
        settings.bind(|| insta::assert_snapshot!(fx.name.clone(), output));
        summary.ran += 1;
    }
    summary
}

/// Compares the diagnostic codes a stage produced with the `@diag` and
/// `@expect` header. Returns a description of every mismatch.
pub fn check_diagnostics(fx: &Fixture, produced: &[String]) -> Result<(), String> {
    let mut expected = fx.directives.diags.clone();
    let mut actual: Vec<String> = produced.to_vec();
    expected.sort();
    actual.sort();
    expected.dedup();
    actual.dedup();

    let missing: Vec<_> = expected.iter().filter(|c| !actual.contains(c)).collect();
    // Notes are informational: unexpected N- codes are not a failure.
    let unexpected: Vec<_> = actual
        .iter()
        .filter(|c| !expected.contains(c) && !c.starts_with("N-"))
        .collect();

    if missing.is_empty() && unexpected.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "{}: missing diagnostics {missing:?}, unexpected diagnostics {unexpected:?}",
            fx.path.display()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimal_header() {
        let d = parse_directives("// @test: parse\n// @desc: x\nmodule m; endmodule\n").unwrap();
        assert_eq!(d.stage, Stage::Parse);
        assert_eq!(d.expect, Expect::Ok);
        assert_eq!(d.phase, 1);
        assert!(!d.strict);
        assert!(!d.blackbox);
        assert!(!d.unexpanded);
    }

    #[test]
    fn full_header() {
        let src = "\
// @test: elab
// @desc: override
// Free text is allowed.
// @expect: warning
// @diag: W-WIDTH-TRUNC
// @top: top
// @define: WIDTH=8
// @define: FAST
// @include: inc
// @library: lib/cells.v
// @library: lib/extra.v
// @phase: 3
// @strict
// @blackbox
// @unexpanded
// @constant: top.mode = 1
// @same: top.a, top.b
// @scan: top.so
// @lrm: 23.10.2, 6.20.2
// @lrm: VLX-ELAB
module top; endmodule
";
        let d = parse_directives(src).unwrap();
        assert_eq!(d.stage, Stage::Elab);
        assert_eq!(d.expect, Expect::Warning);
        assert_eq!(d.diags, vec!["W-WIDTH-TRUNC"]);
        assert_eq!(d.top.as_deref(), Some("top"));
        assert_eq!(
            d.defines,
            vec![
                Define {
                    name: "WIDTH".into(),
                    value: Some("8".into())
                },
                Define {
                    name: "FAST".into(),
                    value: None
                },
            ]
        );
        assert_eq!(d.include_dirs, vec!["inc"]);
        assert_eq!(d.library_files, vec!["lib/cells.v", "lib/extra.v"]);
        assert_eq!(d.phase, 3);
        assert!(d.strict);
        assert!(d.blackbox);
        assert!(d.unexpanded);
        assert_eq!(d.constants, vec![("top.mode".into(), 1)]);
        assert_eq!(d.same, vec![vec!["top.a", "top.b"]]);
        assert_eq!(d.scan.as_deref(), Some("top.so"));
        assert_eq!(d.lrm, vec!["23.10.2", "6.20.2", "VLX-ELAB"]);
    }

    #[test]
    fn header_stops_at_code() {
        let src = "// @test: parse\n// @desc: x\nmodule m; endmodule\n// @bogus\n";
        assert!(parse_directives(src).is_ok());
    }

    #[test]
    fn rejects_bad_headers() {
        let cases = [
            ("// @desc: x\n", "missing @test"),
            ("// @test: parse\n", "missing @desc"),
            ("// @test: nope\n// @desc: x\n", "unknown stage"),
            (
                "// @test: parse\n// @desc: x\n// @bogus: 1\n",
                "unknown directive",
            ),
            ("// @test: parse\n// @test: lex\n// @desc: x\n", "duplicate"),
            (
                "// @test: parse\n// @desc: x\n// @diag: warn-x\n",
                "malformed",
            ),
            (
                "// @test: parse\n// @desc: x\n// @expect: error\n",
                "needs at least one E-",
            ),
            (
                "// @test: parse\n// @desc: x\n// @diag: W-X\n",
                "cannot list E- or W-",
            ),
            (
                "// @test: parse\n// @desc: x\n// @expect: warning\n// @diag: E-X\n// @diag: W-X\n",
                "no E- codes",
            ),
            (
                "// @test: elab\n// @desc: x\n// @phase: 1\n",
                "earlier than",
            ),
            (
                "// @test: parse\n// @desc: x\n// @strict: yes\n",
                "no value",
            ),
            ("// @test: elab\n// @desc: x\n// @blackbox: y\n", "no value"),
            (
                "// @test: elab\n// @desc: x\n// @library\n",
                "needs a value",
            ),
            (
                "// @test: parse\n// @desc: x\n// @lrm: 11.x\n",
                "malformed @lrm",
            ),
            (
                "// @test: parse\n// @desc: x\n// @lrm: vlx-a\n",
                "malformed @lrm",
            ),
        ];
        for (src, needle) in cases {
            let e = parse_directives(src).unwrap_err();
            assert!(
                e.message.contains(needle),
                "for {src:?}: expected '{needle}' in '{}'",
                e.message
            );
        }
    }

    #[test]
    fn lrm_refs() {
        for ok in ["11", "11.6", "22.5.1", "VLX-NETLIST", "VLX-VERIF-SKIP"] {
            assert!(is_valid_lrm_ref(ok), "{ok}");
        }
        for bad in ["", "11.", ".6", "11.a", "VLX-", "VLX-foo", "LRM-1"] {
            assert!(!is_valid_lrm_ref(bad), "{bad}");
        }
    }

    #[test]
    fn diag_codes() {
        for ok in ["E-UNDECLARED", "W-VERIF-SKIP", "N-NONSYNTH", "E-X1"] {
            assert!(is_valid_diag_code(ok), "{ok}");
        }
        for bad in ["E", "E-", "X-FOO", "W-foo", "W--A", "E-A-", "WVERIF"] {
            assert!(!is_valid_diag_code(bad), "{bad}");
        }
    }
}
