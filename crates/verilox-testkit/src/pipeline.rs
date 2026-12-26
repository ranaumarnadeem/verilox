// SPDX-License-Identifier: Apache-2.0
//! Runs verilox stages on fixtures and renders their output for snapshots.

use std::fmt::Write as _;

use verilox_analysis::{signal_name, Dataflow, SignalBits};
use verilox_const::LogicVec;
use verilox_diag::Diagnostic;
use verilox_elab::Design;
use verilox_span::{FileId, SourceDb, Span};
use verilox_syntax::internal::{lex, Role};
use verilox_syntax::{
    parse, preprocess, preprocess_all, Define, EventKind, KeywordVersion, Options, ParseOptions,
    Preprocessed, SyntaxKind,
};

use crate::invariants::{render, Diag};
use crate::{fixtures_root, Fixture};

/// What one stage produced for one fixture.
#[derive(Debug, Clone, Default)]
pub struct StageRun {
    /// Snapshot text.
    pub rendered: String,
    /// Diagnostic codes produced.
    pub codes: Vec<String>,
    /// Byte spans in the fixture of every token and diagnostic.
    pub spans: Vec<(usize, usize)>,
    /// Fixture text rebuilt from the stage output, where the stage keeps it.
    pub reprinted: Option<String>,
}

/// Source database showing paths relative to `tests/fixtures`, with the
/// fixture loaded.
pub fn load(fx: &Fixture) -> (SourceDb, FileId) {
    let mut db = SourceDb::with_display_root(fixtures_root());
    let id = match db.load(&fx.path) {
        Ok(id) => id,
        Err(_) => db.add(fx.name.clone(), fx.source.clone()),
    };
    (db, id)
}

/// `line:col` in the fixture, `file:line:col` elsewhere.
pub fn location(db: &SourceDb, main: FileId, span: Span) -> String {
    let file = db.file(span.file);
    if file.path().is_none() && span.file != main {
        return file.name().to_string();
    }
    let lc = db.line_col(span);
    if span.file == main {
        format!("{}:{}", lc.line, lc.col)
    } else {
        format!("{}:{}:{}", file.name(), lc.line, lc.col)
    }
}

/// Diagnostics in snapshot form.
pub fn diags(db: &SourceDb, main: FileId, list: &[Diagnostic]) -> Vec<Diag> {
    list.iter()
        .map(|d| {
            let lc = db.line_col(d.span);
            Diag {
                file: (d.span.file != main).then(|| db.file(d.span.file).name().to_string()),
                line: lc.line,
                col: lc.col,
                code: d.code.as_str().to_string(),
                message: d.message.clone(),
                notes: d
                    .notes
                    .iter()
                    .map(|n| match n.span {
                        Some(s) => format!("{} {}", location(db, main, s), n.message),
                        None => n.message.clone(),
                    })
                    .collect(),
            }
        })
        .collect()
}

fn spans_in(main: FileId, spans: impl Iterator<Item = Span>) -> Vec<(usize, usize)> {
    spans
        .filter(|s| s.file == main)
        .map(|s| (s.start as usize, s.end as usize))
        .collect()
}

/// Preprocessor options from the fixture header.
pub fn options(fx: &Fixture) -> Options {
    let mut options = Options::default();
    options.defines = fx
        .directives
        .defines
        .iter()
        .map(|d| Define {
            name: d.name.clone(),
            value: d.value.clone(),
        })
        .collect();
    options.include_dirs = fx.include_paths();
    options.keyword_version = KeywordVersion::default();
    options
}

/// Parser options from the fixture header.
pub fn parse_options(fx: &Fixture) -> ParseOptions {
    let mut options = ParseOptions::default();
    options.strict = fx.directives.strict;
    options
}

/// Preprocesses a fixture: expanded text, then the macro expansions and the
/// directives with lasting effect.
pub fn preprocess_fixture(fx: &Fixture) -> StageRun {
    let (mut db, main) = load(fx);
    let pp = preprocess(&mut db, main, &options(fx));
    let mut body = pp.expanded_text(&db);
    render_expansions(&db, main, &pp, &mut body);
    render_events(&db, main, &pp, &mut body);
    let ds = diags(&db, main, &pp.diagnostics);
    StageRun {
        rendered: render(&ds, &body),
        codes: ds.iter().map(|d| d.code.clone()).collect(),
        spans: spans_in(
            main,
            pp.tokens
                .iter()
                .map(|t| t.span)
                .chain(pp.diagnostics.iter().map(|d| d.span)),
        ),
        reprinted: Some(pp.original_text(&db, main)),
    }
}

fn render_expansions(db: &SourceDb, main: FileId, pp: &Preprocessed, body: &mut String) {
    if pp.expansions.is_empty() {
        return;
    }
    body.push_str("-- expansions --\n");
    for (i, e) in pp.expansions.iter().enumerate() {
        let mut depth = 0;
        let mut parent = e.parent;
        while let Some(p) = parent {
            depth += 1;
            parent = pp.expansions.get(p.index()).and_then(|x| x.parent);
        }
        let produced: Vec<&str> = pp
            .tokens
            .iter()
            .filter(|t| t.role == Role::Significant && t.expansion.map(|x| x.index()) == Some(i))
            .map(|t| db.text(t.span))
            .collect();
        let defined = match e.definition {
            Some(s) => format!("defined {}", location(db, main, s)),
            None => "predefined".to_string(),
        };
        let produced = if produced.is_empty() {
            String::new()
        } else {
            format!(": {}", produced.join(" "))
        };
        let _ = writeln!(
            body,
            "{}{} `{} {defined}{produced}",
            "  ".repeat(depth),
            location(db, main, e.use_span),
            e.name,
        );
    }
}

fn render_events(db: &SourceDb, main: FileId, pp: &Preprocessed, body: &mut String) {
    if pp.events.is_empty() {
        return;
    }
    body.push_str("-- directives --\n");
    for e in &pp.events {
        let what = match &e.kind {
            EventKind::Include(f) => format!("include {}", db.file(*f).name()),
            EventKind::Timescale {
                unit, precision, ..
            } => format!(
                "timescale {}{} / {}{}",
                unit.magnitude,
                unit.unit.as_str(),
                precision.magnitude,
                precision.unit.as_str()
            ),
            EventKind::DefaultNettype(n) => format!("default_nettype {n}"),
            EventKind::ResetAll => "resetall".into(),
            EventKind::CellDefine => "celldefine".into(),
            EventKind::EndCellDefine => "endcelldefine".into(),
            EventKind::UnconnectedDrive(p) => format!("unconnected_drive {p}"),
            EventKind::NoUnconnectedDrive => "nounconnected_drive".into(),
            EventKind::Line {
                line, name, level, ..
            } => {
                let file = db.file(e.span.file);
                let next = file.line_start(db.line_col(e.span).line + 1);
                let shown = file.location(next);
                format!(
                    "line {line} \"{name}\" {level}; the next line reports as {}:{}",
                    shown.name, shown.pos.line
                )
            }
            EventKind::Pragma(n) => format!("pragma {n}"),
            EventKind::BeginKeywords(v) => format!("begin_keywords \"{}\"", v.spec()),
            EventKind::EndKeywords => "end_keywords".into(),
            other => format!("{other:?}"),
        };
        let applies = pp.tokens[e.token.min(pp.tokens.len())..]
            .iter()
            .find(|t| t.role == Role::Significant)
            .map(|t| format!("'{}' at {}", db.text(t.span), location(db, main, t.span)))
            .unwrap_or_else(|| "end of input".into());
        let _ = writeln!(
            body,
            "{} {what}; applies from {applies}",
            location(db, main, e.span)
        );
    }
}

/// Preprocesses and parses a fixture: the syntax tree, one node per line.
pub fn parse_fixture(fx: &Fixture) -> StageRun {
    let (mut db, main) = load(fx);
    let pp = preprocess(&mut db, main, &options(fx));
    let tree = parse(&db, &pp, &parse_options(fx));
    let mut all = pp.diagnostics.clone();
    all.extend(tree.diagnostics.iter().cloned());
    let ds = diags(&db, main, &all);
    StageRun {
        rendered: render(&ds, &tree.debug_tree()),
        codes: ds.iter().map(|d| d.code.clone()).collect(),
        spans: spans_in(
            main,
            pp.tokens
                .iter()
                .map(|t| t.span)
                .chain(all.iter().map(|d| d.span)),
        ),
        reprinted: Some(tree.original_text(&pp, main)),
    }
}

/// An elaborated fixture with the source database it was read from.
pub struct Elaborated {
    /// Sources: the fixture and its library files.
    pub db: SourceDb,
    /// The fixture.
    pub main: FileId,
    /// Diagnostics of every stage.
    pub diagnostics: Vec<Diagnostic>,
    /// The design.
    pub design: verilox_elab::Design,
    /// Its definitions.
    pub lib: verilox_hir::Library,
}

/// Preprocesses, parses and elaborates a fixture with its `@library` files,
/// from its `@top` (or every uninstantiated module for `auto`).
pub fn elaborate_fixture(fx: &Fixture) -> Elaborated {
    let (mut db, main) = load(fx);
    let opts = options(fx);
    let mut files = vec![(main, false)];
    for p in fx.library_paths() {
        if let Ok(id) = db.load(&p) {
            files.push((id, true));
        }
    }
    let parse_opts = parse_options(fx);
    let ids: Vec<_> = files.iter().map(|&(f, _)| f).collect();
    let pps = preprocess_all(&mut db, &ids, &opts);
    let trees: Vec<_> = pps.iter().map(|pp| parse(&db, pp, &parse_opts)).collect();
    let inputs: Vec<verilox_hir::internal::Input> = files
        .iter()
        .zip(pps.iter().zip(&trees))
        .map(
            |(&(file, library), (pp, parse))| verilox_hir::internal::Input {
                file,
                pp,
                parse,
                library,
            },
        )
        .collect();
    let lib = verilox_hir::internal::library(&inputs);
    let tops = match fx.directives.top.as_deref() {
        None | Some("auto") => Vec::new(),
        Some(t) => vec![t.to_string()],
    };
    let mut elab_options = verilox_elab::Options::default();
    elab_options.tops = tops;
    elab_options.blackbox_unknown = fx.directives.blackbox;
    elab_options.expand = !fx.directives.unexpanded;
    for &(id, _) in &files {
        if let Some(path) = db.file(id).path() {
            elab_options.files.insert(id, path.to_path_buf());
        }
    }
    let design = verilox_elab::elaborate(&lib, &elab_options);
    let mut diagnostics: Vec<Diagnostic> = pps
        .iter()
        .flat_map(|p| p.diagnostics.iter().cloned())
        .collect();
    diagnostics.extend(trees.iter().flat_map(|t| t.diagnostics.iter().cloned()));
    diagnostics.extend(design.diagnostics.iter().cloned());
    Elaborated {
        db,
        main,
        diagnostics,
        design,
        lib,
    }
}

/// Elaborates a fixture: the instance hierarchy with parameters, ports,
/// generate scopes and signals.
pub fn elab_fixture(fx: &Fixture) -> StageRun {
    let e = elaborate_fixture(fx);
    let ds = diags(&e.db, e.main, &e.diagnostics);
    StageRun {
        rendered: render(&ds, &verilox_elab::to_text(&e.design)),
        codes: ds.iter().map(|d| d.code.clone()).collect(),
        spans: spans_in(e.main, e.diagnostics.iter().map(|d| d.span)),
        reprinted: None,
    }
}

/// Clock domain crossings and, for a fixture with a scan output, what a
/// scan test cannot control and the scan chain.
fn crossings_and_scan(fx: &Fixture, design: &Design, df: &Dataflow) -> String {
    let names = |bits: &[SignalBits]| {
        let names: Vec<String> = bits.iter().map(|b| b.name(design)).collect();
        names.join(", ")
    };
    let mut out = String::new();
    let find = |name: &String| SignalBits::find(design, name);
    let same = fx.directives.same.iter();
    let same: Vec<Vec<SignalBits>> = same.map(|g| g.iter().filter_map(find).collect()).collect();
    let crossings = df.clock_crossings(design, &same);
    if !crossings.is_empty() {
        out.push_str("-- crossings --\n");
    }
    for c in &crossings {
        let _ = writeln!(
            out,
            "{} ({}) -> ({}), protection {}\n  from {}\n  to {}",
            c.kind.as_str(),
            names(&c.from_clocks),
            names(&c.to_clocks),
            c.protection.as_str(),
            names(&c.from),
            names(&c.to),
        );
    }
    let Some(output) = fx.directives.scan.as_ref().and_then(find) else {
        return out;
    };
    out.push_str("-- scan --\n");
    for t in df.test_issues() {
        let registers = t.registers.iter().filter_map(|r| {
            let d = df.drivers.get(df.registers.get(*r)?.driver)?;
            Some(SignalBits::new(d.signal, d.lsb, d.width))
        });
        let registers: Vec<SignalBits> = registers.collect();
        let source = t
            .source
            .text(&|s, lsb, width| signal_name(design, s, lsb, width));
        let _ = writeln!(out, "{} {source}: {}", t.kind.as_str(), names(&registers));
    }
    let chain = df.scan_chain(output);
    let _ = writeln!(
        out,
        "chain from {} ({}): {}",
        chain.start.name(design),
        if chain.complete { "input" } else { "broken" },
        names(&chain.bits),
    );
    out
}

/// Elaborates a fixture and runs the dataflow analysis: drivers and loads
/// per signal, registers, latches, memories, cones and crossings.
pub fn dataflow_fixture(fx: &Fixture) -> StageRun {
    let e = elaborate_fixture(fx);
    let mut df = verilox_analysis::analyze(&e.design);
    let given: Vec<(SignalBits, LogicVec)> = fx
        .directives
        .constants
        .iter()
        .filter_map(|(name, value)| {
            let bits = SignalBits::find(&e.design, name)?;
            Some((bits, LogicVec::from_u64(64, *value, false)))
        })
        .collect();
    if !given.is_empty() {
        df = df.with_constants(&given);
    }
    let mut all = e.diagnostics.clone();
    all.extend(df.diagnostics.iter().cloned());
    let ds = diags(&e.db, e.main, &all);
    let loc = |s: Span| format!("@{}", location(&e.db, e.main, s));
    let mut text = verilox_analysis::to_text(&e.design, &df, &loc);
    text.push_str(&crossings_and_scan(fx, &e.design, &df));
    StageRun {
        rendered: render(&ds, &text),
        codes: ds.iter().map(|d| d.code.clone()).collect(),
        spans: spans_in(e.main, all.iter().map(|d| d.span)),
        reprinted: None,
    }
}

/// Codegen fixtures: `roundtrip_*` reprint the file from its syntax tree;
/// `emit_*` with a `@top` print the elaborated design, `rtlil_*` its RTLIL,
/// others the normalized file.
pub fn codegen_fixture(fx: &Fixture) -> StageRun {
    if fx.name.starts_with("rtlil_") && fx.directives.top.is_some() {
        let e = elaborate_fixture(fx);
        let out = verilox_codegen::emit_rtlil(&e.design);
        let mut all = e.diagnostics.clone();
        all.extend(out.diagnostics.iter().cloned());
        let ds = diags(&e.db, e.main, &all);
        return StageRun {
            rendered: render(&ds, &out.text),
            codes: ds.iter().map(|d| d.code.clone()).collect(),
            spans: spans_in(e.main, all.iter().map(|d| d.span)),
            reprinted: None,
        };
    }
    if fx.name.starts_with("emit_") && fx.directives.top.is_some() {
        let e = elaborate_fixture(fx);
        let out = verilox_codegen::emit_elaborated(&e.design, &e.lib);
        let mut all = e.diagnostics.clone();
        all.extend(out.diagnostics.iter().cloned());
        let ds = diags(&e.db, e.main, &all);
        return StageRun {
            rendered: render(&ds, &out.text),
            codes: ds.iter().map(|d| d.code.clone()).collect(),
            spans: spans_in(e.main, all.iter().map(|d| d.span)),
            reprinted: None,
        };
    }
    let (mut db, main) = load(fx);
    let pp = preprocess(&mut db, main, &options(fx));
    let tree = parse(&db, &pp, &parse_options(fx));
    let mut all = pp.diagnostics.clone();
    all.extend(tree.diagnostics.iter().cloned());
    let ds = diags(&db, main, &all);
    let (body, reprinted) = if fx.name.starts_with("roundtrip_") {
        let text = verilox_codegen::reprint(&tree, &pp, main);
        let body = if text == db.file(main).text() {
            format!("reprint identical to the source ({} bytes)\n", text.len())
        } else {
            text.clone()
        };
        (body, Some(text))
    } else {
        (verilox_codegen::emit(&tree.syntax()), None)
    };
    StageRun {
        rendered: render(&ds, &body),
        codes: ds.iter().map(|d| d.code.clone()).collect(),
        spans: spans_in(main, all.iter().map(|d| d.span)),
        reprinted,
    }
}

/// Lexes a fixture without preprocessing: one token per line, whitespace
/// and newlines left out.
pub fn lex_fixture(fx: &Fixture) -> StageRun {
    let (db, main) = load(fx);
    let text = db.file(main).text();
    let lexed = lex(text, main, KeywordVersion::default());
    let mut body = String::new();
    for t in &lexed.tokens {
        if matches!(t.kind, SyntaxKind::Whitespace | SyntaxKind::Newline) {
            continue;
        }
        let lc = db.line_col(t.span);
        let _ = writeln!(
            body,
            "{}:{} {:?} {:?}",
            lc.line,
            lc.col,
            t.kind,
            db.text(t.span)
        );
    }
    let ds = diags(&db, main, &lexed.diagnostics);
    StageRun {
        rendered: render(&ds, &body),
        codes: ds.iter().map(|d| d.code.clone()).collect(),
        spans: spans_in(
            main,
            lexed
                .tokens
                .iter()
                .map(|t| t.span)
                .chain(lexed.diagnostics.iter().map(|d| d.span)),
        ),
        reprinted: Some(lexed.tokens.iter().map(|t| db.text(t.span)).collect()),
    }
}
