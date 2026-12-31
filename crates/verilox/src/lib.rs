// SPDX-License-Identifier: Apache-2.0
//! Fast parser, elaborator and analyzer for synthesizable Verilog and SystemVerilog
//!
//! # Stability
//!
//! The 0.0 releases are previews, and each may change the API. From 0.1.0 on,
//! verilox follows semantic versioning on four surfaces: the Rust API
//! reachable from this crate, the Python names declared in the package's
//! type stub, the JSON documents under their `format` and `schema` keys, and
//! the diagnostic codes.
//! Items hidden from this documentation are not part of the API. Neither
//! are diagnostic message wording, the text and DOT renderings, or
//! performance. Constructs modeled as [`elab::ir::ExprKind::Opaque`] or
//! [`analysis::Node::Unknown`] may get dedicated variants in any release.

use std::collections::HashSet;
use std::fmt;
use std::path::PathBuf;

mod needed;
pub mod netlist;
pub mod rewrite;
mod sources;
mod texts;

pub use verilox_analysis as analysis;
pub use verilox_codegen as codegen;
pub use verilox_const as value;
pub use verilox_diag as diag;
pub use verilox_elab as elab;
pub use verilox_hir as hir;
pub use verilox_span as span;
pub use verilox_syntax as syntax;

pub use sources::Sources;

use verilox_diag::Diagnostic;
use verilox_span::internal::on_large_stack;
use verilox_span::{FileId, SourceDb};
use verilox_syntax::internal::{preprocess_next, UnitMacros};
use verilox_syntax::{Options, ParseOptions};

use needed::Needed;
use texts::Texts;

/// A compiled design with everything needed to inspect and report on it.
#[non_exhaustive]
pub struct Compiled {
    /// The source files and their text.
    pub db: SourceDb,
    /// The elaborated design.
    pub design: elab::Design,
    /// Diagnostics of every stage, in stage order.
    pub diagnostics: Vec<Diagnostic>,
    index: hir::internal::Index,
    /// What the design was read from.
    sources: Sources,
}

impl Compiled {
    /// Definitions and syntax trees of every file. Syntax nodes cannot
    /// leave the thread that made them, so each call opens the trees again:
    /// keep the result while you need it.
    pub fn library(&self) -> hir::Library {
        self.index.library()
    }

    /// The syntax trees of the source and library files, for the Python
    /// package. Not part of the API.
    #[doc(hidden)]
    pub fn syntax_tables(&self) -> Vec<hir::internal::Table> {
        self.index.tables()
    }

    /// Whether any diagnostic is an error.
    pub fn has_errors(&self) -> bool {
        diag::has_errors(&self.diagnostics)
    }

    /// Runs the dataflow analysis, which needs [`Sources::expand`].
    pub fn dataflow(&self) -> analysis::Dataflow {
        analysis::analyze(&self.design)
    }
}

impl fmt::Debug for Compiled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Compiled")
            .field("instances", &self.design.instances().len())
            .field("diagnostics", &self.diagnostics.len())
            .finish_non_exhaustive()
    }
}

/// Why [`compile`] could not run or a file list could not be read. Errors
/// in the design are diagnostics instead.
#[derive(Debug)]
#[non_exhaustive]
pub enum CompileError {
    /// A source file, library file or file list could not be read.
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

/// The preprocessed and parsed files of a design.
pub(crate) struct Front {
    pub db: SourceDb,
    files: Vec<(FileId, bool)>,
    pps: Vec<syntax::Preprocessed>,
    trees: Vec<syntax::Parse>,
}

impl Front {
    pub fn index(&self) -> hir::internal::Index {
        hir::internal::Index::new(&inputs(&self.files, &self.pps, &self.trees))
    }

    pub fn diagnostics(&self) -> impl Iterator<Item = &Diagnostic> {
        let lexical = self.pps.iter().flat_map(|p| &p.diagnostics);
        lexical.chain(self.trees.iter().flat_map(|t| &t.diagnostics))
    }
}

/// Preprocesses and parses `sources`.
pub(crate) fn read(sources: &Sources) -> Result<Front, CompileError> {
    let mut texts = Texts::default();
    loop {
        if let Some(front) = front_end(sources, &mut texts)? {
            return Ok(front);
        }
    }
}

/// Preprocesses, parses and elaborates `sources`. Errors in the design are
/// diagnostics; only unreadable files are an `Err`.
pub fn compile(sources: &Sources) -> Result<Compiled, CompileError> {
    on_large_stack(|| {
        let front = read(sources)?;
        let index = front.index();
        let mut diagnostics: Vec<Diagnostic> = front.diagnostics().cloned().collect();
        // The tokens take a quarter of the memory of a netlist.
        let Front {
            db,
            files,
            pps,
            trees,
        } = front;
        drop((pps, trees));
        let mut elab_options = elab::Options::default();
        elab_options.tops.clone_from(&sources.tops);
        elab_options.blackbox_unknown = sources.blackbox_unknown;
        elab_options.expand = sources.expand;
        for &(id, _) in &files {
            if let Some(path) = db.file(id).path() {
                elab_options.files.insert(id, path.to_path_buf());
            }
        }
        let design = elab::elaborate(&index.library(), &elab_options);
        diagnostics.extend(design.diagnostics.iter().cloned());
        Ok(Compiled {
            db,
            design,
            diagnostics,
            index,
            sources: sources.clone(),
        })
    })
}

/// `None` when reading the sources changes `roles`.
fn front_end(sources: &Sources, roles: &mut Texts) -> Result<Option<Front>, CompileError> {
    let mut db = SourceDb::new();
    let mut files = Vec::new();
    let load = |db: &mut SourceDb, path: &PathBuf| {
        db.load(path).map_err(|source| CompileError::Read {
            path: path.clone(),
            source,
        })
    };
    let mut texts = Vec::new();
    for (name, text) in &sources.texts {
        let id = db.add_in_place(name, text);
        if !texts.contains(&id) {
            texts.push(id);
        }
    }
    for path in &sources.files {
        files.push((load(&mut db, path)?, false));
    }
    let mut libraries = Vec::new();
    for path in &sources.libraries {
        libraries.push((load(&mut db, path)?, true));
    }
    let named: HashSet<FileId> = files.iter().chain(&libraries).map(|f| f.0).collect();
    texts.retain(|t| !named.contains(t));
    let in_place = |t: &FileId| db.file(*t).path().is_some();
    let own = texts
        .iter()
        .filter(|t| !in_place(t) || roles.is_source(**t));
    files.extend(own.map(|&t| (t, false)));
    files.extend(libraries);
    texts.retain(in_place);
    let mut options = Options::default();
    options.defines.clone_from(&sources.defines);
    options.include_dirs.clone_from(&sources.include_dirs);
    options.keyword_version = sources.keywords;
    let mut parse_options = ParseOptions::default();
    parse_options.strict = sources.strict;
    let mut unit = UnitMacros::default();
    let mut pps = Vec::new();
    for &(file, _) in &files {
        pps.push(preprocess_next(&mut db, file, &options, &mut unit));
    }
    let search = !sources.library_dirs.is_empty();
    if !search && !roles.settled(&texts, &files, &pps, &[]) {
        return Ok(None);
    }
    let mut trees = Vec::new();
    for pp in &pps {
        trees.push(syntax::parse(&db, pp, &parse_options));
    }
    if search {
        let mut needed = Needed::default();
        for (&(_, library), tree) in files.iter().zip(&trees) {
            needed.add(tree, library);
        }
        needed.want(&sources.tops);
        while let Some(name) = needed.next() {
            let Some(path) = sources.library_file(&name) else {
                continue;
            };
            let file = load(&mut db, &path)?;
            let top = texts.contains(&file) && sources.tops.contains(&name);
            if top || files.iter().any(|&(f, _)| f == file) {
                continue;
            }
            let pp = preprocess_next(&mut db, file, &options, &mut unit);
            let tree = syntax::parse(&db, &pp, &parse_options);
            needed.add(&tree, true);
            files.push((file, true));
            pps.push(pp);
            trees.push(tree);
        }
        let mut ask = Vec::new();
        if texts.iter().any(|&t| roles.is_source(t)) {
            let names = needed.used().filter(|n| !sources.tops.contains(n));
            let paths = names.filter_map(|n| sources.library_file(n)?.canonicalize().ok());
            ask.extend(paths.filter_map(|p| db.find(&p)));
        }
        if !roles.settled(&texts, &files, &pps, &ask) {
            return Ok(None);
        }
    }
    if !sources.parameters.is_empty() {
        let text = hir::internal::parameters_text(&sources.parameters);
        let file = db.add("<parameters>", text);
        let pp = preprocess_next(&mut db, file, &options, &mut unit);
        trees.push(syntax::parse(&db, &pp, &parse_options));
        pps.push(pp);
        files.push((file, true));
    }
    Ok(Some(Front {
        db,
        files,
        pps,
        trees,
    }))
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

#[doc(hidden)]
pub mod internal {
    use std::path::Path;

    use verilox_syntax::Define;

    use crate::Sources;

    /// A macro from `NAME` or `NAME=VALUE`.
    pub fn define(text: &str) -> Define {
        crate::sources::define(text)
    }

    /// Applies `+incdir+DIR` or `+define+NAME=VALUE`; whether `argument`
    /// starts with `+`.
    pub fn plus_argument(sources: &mut Sources, argument: &str) -> bool {
        sources.plus_argument(argument, Path::new(""))
    }
}
