// SPDX-License-Identifier: Apache-2.0
//! Fast parser, elaborator and analyzer for synthesizable Verilog and SystemVerilog

use std::path::PathBuf;

pub use verilox_analysis as analysis;
pub use verilox_codegen as codegen;
pub use verilox_const as value;
pub use verilox_diag as diag;
pub use verilox_elab as elab;
pub use verilox_hir as hir;
pub use verilox_span as span;
pub use verilox_syntax as syntax;

use verilox_diag::Diagnostic;
use verilox_span::SourceDb;
use verilox_syntax::{KeywordVersion, Options, ParseOptions};

/// What to compile.
#[derive(Clone, Debug, Default)]
pub struct Sources {
    /// Source files, in order.
    pub files: Vec<PathBuf>,
    /// Library files (`-v`): their modules resolve instances but are never
    /// tops.
    pub libraries: Vec<PathBuf>,
    /// Directories searched by `` `include``.
    pub include_dirs: Vec<PathBuf>,
    /// Predefined macros.
    pub defines: Vec<syntax::Define>,
    /// Keyword set; the default is IEEE 1800-2023.
    pub keywords: KeywordVersion,
    /// Report verification constructs as errors.
    pub strict: bool,
    /// Top modules; empty to pick every module that is never instantiated.
    pub tops: Vec<String>,
    /// Treat undefined modules as black-box cells.
    pub blackbox_unknown: bool,
}

/// A compiled design with everything needed to inspect and report on it.
pub struct Compiled {
    /// The source files and their text.
    pub db: SourceDb,
    /// Definitions and syntax trees of every file.
    pub library: hir::Library,
    /// The elaborated design.
    pub design: elab::Design,
    /// Diagnostics of every stage, in stage order.
    pub diagnostics: Vec<Diagnostic>,
}

impl Compiled {
    /// Whether any diagnostic is an error.
    pub fn has_errors(&self) -> bool {
        diag::has_errors(&self.diagnostics)
    }

    /// Runs the dataflow analysis.
    pub fn dataflow(&self) -> analysis::Dataflow {
        analysis::analyze(&self.design)
    }
}

/// Preprocesses, parses and elaborates `sources`. Errors in the design are
/// diagnostics; only unreadable files are an `Err`.
pub fn compile(sources: &Sources) -> Result<Compiled, String> {
    let mut db = SourceDb::new();
    let mut files = Vec::new();
    for (path, library) in sources
        .files
        .iter()
        .map(|p| (p, false))
        .chain(sources.libraries.iter().map(|p| (p, true)))
    {
        let id = db
            .load(path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        files.push((id, library));
    }
    let options = Options {
        defines: sources.defines.clone(),
        include_dirs: sources.include_dirs.clone(),
        keyword_version: sources.keywords,
    };
    let pps: Vec<_> = files
        .iter()
        .map(|&(f, _)| syntax::preprocess(&mut db, f, &options))
        .collect();
    let parse_options = ParseOptions {
        strict: sources.strict,
    };
    let trees: Vec<_> = pps
        .iter()
        .map(|pp| syntax::parse(&db, pp, &parse_options))
        .collect();
    let inputs: Vec<hir::Input> = files
        .iter()
        .zip(pps.iter().zip(&trees))
        .map(|(&(file, library), (pp, parse))| hir::Input {
            file,
            pp,
            parse,
            library,
        })
        .collect();
    let library = hir::Library::build(&inputs);
    let design = elab::elaborate(
        &library,
        &elab::Options {
            tops: sources.tops.clone(),
            blackbox_unknown: sources.blackbox_unknown,
            max_instances: None,
        },
    );
    let mut diagnostics: Vec<Diagnostic> = pps
        .iter()
        .flat_map(|p| p.diagnostics.iter().cloned())
        .collect();
    diagnostics.extend(trees.iter().flat_map(|t| t.diagnostics.iter().cloned()));
    diagnostics.extend(design.diagnostics.iter().cloned());
    Ok(Compiled {
        db,
        library,
        design,
        diagnostics,
    })
}
