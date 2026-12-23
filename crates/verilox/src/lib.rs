// SPDX-License-Identifier: Apache-2.0
//! Fast parser, elaborator and analyzer for synthesizable Verilog and SystemVerilog
//!
//! # Stability
//!
//! verilox follows semantic versioning on four surfaces: the Rust API
//! reachable from this crate, the Python names declared in the package's
//! type stub, the JSON documents under their `format` and `schema` keys, and
//! the diagnostic codes.
//! Items hidden from this documentation are not part of the API. Neither
//! are diagnostic message wording, the text and DOT renderings, or
//! performance. Constructs modeled as [`elab::ir::ExprKind::Opaque`] or
//! [`analysis::Node::Unknown`] may get dedicated variants in any release.

use std::fmt;
use std::path::PathBuf;

pub mod rewrite;

pub use verilox_analysis as analysis;
pub use verilox_codegen as codegen;
pub use verilox_const as value;
pub use verilox_diag as diag;
pub use verilox_elab as elab;
pub use verilox_hir as hir;
pub use verilox_span as span;
pub use verilox_syntax as syntax;

use verilox_diag::Diagnostic;
use verilox_span::{FileId, SourceDb};
use verilox_syntax::{KeywordVersion, Options, ParseOptions};

/// What to compile. Start from `Sources::default()` and set fields.
#[derive(Clone, Debug)]
#[non_exhaustive]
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
    /// Elaborate what is inside every instance, the default; see
    /// [`elab::Options::expand`].
    pub expand: bool,
}

impl Default for Sources {
    fn default() -> Sources {
        Sources {
            files: Vec::new(),
            libraries: Vec::new(),
            include_dirs: Vec::new(),
            defines: Vec::new(),
            keywords: KeywordVersion::default(),
            strict: false,
            tops: Vec::new(),
            blackbox_unknown: false,
            expand: true,
        }
    }
}

/// A compiled design with everything needed to inspect and report on it.
#[non_exhaustive]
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

    /// Runs the dataflow analysis, which needs [`Sources::expand`].
    pub fn dataflow(&self) -> analysis::Dataflow {
        analysis::analyze(&self.design)
    }
}

/// Why [`compile`] could not run. Errors in the design are diagnostics
/// instead.
#[derive(Debug)]
#[non_exhaustive]
pub enum CompileError {
    /// A source or library file could not be read.
    #[non_exhaustive]
    Read {
        /// The file.
        path: PathBuf,
        /// Why it could not be read; the message includes it.
        source: std::io::Error,
    },
}

impl fmt::Display for CompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CompileError::Read { path, source } => write!(f, "{}: {source}", path.display()),
        }
    }
}

impl std::error::Error for CompileError {}

/// Preprocesses, parses and elaborates `sources`. Errors in the design are
/// diagnostics; only unreadable files are an `Err`.
pub fn compile(sources: &Sources) -> Result<Compiled, CompileError> {
    let (db, files, pps, trees, design) = on_large_stack(|| front_end(sources))?;
    let library = hir::internal::library(&inputs(&files, &pps, &trees));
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

type FrontEnd = (
    SourceDb,
    Vec<(FileId, bool)>,
    Vec<syntax::Preprocessed>,
    Vec<syntax::Parse>,
    elab::Design,
);

/// Everything from reading the files to elaboration. The syntax trees it
/// builds stay on its thread, so the caller builds its own library.
fn front_end(sources: &Sources) -> Result<FrontEnd, CompileError> {
    let mut db = SourceDb::new();
    let mut files = Vec::new();
    for (path, library) in sources
        .files
        .iter()
        .map(|p| (p, false))
        .chain(sources.libraries.iter().map(|p| (p, true)))
    {
        let id = db.load(path).map_err(|source| CompileError::Read {
            path: path.clone(),
            source,
        })?;
        files.push((id, library));
    }
    let mut options = Options::default();
    options.defines.clone_from(&sources.defines);
    options.include_dirs.clone_from(&sources.include_dirs);
    options.keyword_version = sources.keywords;
    let ids: Vec<_> = files.iter().map(|&(f, _)| f).collect();
    let pps = syntax::preprocess_all(&mut db, &ids, &options);
    let mut parse_options = ParseOptions::default();
    parse_options.strict = sources.strict;
    let trees: Vec<_> = pps
        .iter()
        .map(|pp| syntax::parse(&db, pp, &parse_options))
        .collect();
    let library = hir::internal::library(&inputs(&files, &pps, &trees));
    let mut elab_options = elab::Options::default();
    elab_options.tops.clone_from(&sources.tops);
    elab_options.blackbox_unknown = sources.blackbox_unknown;
    elab_options.expand = sources.expand;
    for &(id, _) in &files {
        if let Some(path) = db.file(id).path() {
            elab_options.files.insert(id, path.to_path_buf());
        }
    }
    let design = elab::elaborate(&library, &elab_options);
    Ok((db, files, pps, trees, design))
}

fn inputs<'a>(
    files: &[(FileId, bool)],
    pps: &'a [syntax::Preprocessed],
    trees: &'a [syntax::Parse],
) -> Vec<hir::internal::Input<'a>> {
    files
        .iter()
        .zip(pps.iter().zip(trees))
        .map(|(&(file, library), (pp, parse))| hir::internal::Input {
            file,
            pp,
            parse,
            library,
        })
        .collect()
}

/// Stack reserved for the front end, which recurses through syntax trees
/// and constant function calls; only the part that is used is committed.
const STACK: usize = 1 << 30;

/// Runs `f` on a thread with [`STACK`], or on this one when no thread can
/// be started, so how deep a design may nest does not depend on the
/// caller's stack.
fn on_large_stack<T: Send>(f: impl Fn() -> T + Sync) -> T {
    let worker = std::thread::Builder::new().stack_size(STACK);
    std::thread::scope(|scope| match worker.spawn_scoped(scope, &f) {
        Ok(handle) => handle
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
        Err(_) => f(),
    })
}
