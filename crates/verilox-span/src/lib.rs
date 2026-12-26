// SPDX-License-Identifier: Apache-2.0
//! Source files, spans and source maps for verilox

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::ops::Range;
use std::path::{absolute, Path, PathBuf};

/// Index of a file in a [`SourceDb`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FileId(u32);

impl FileId {
    /// Position of the file in its [`SourceDb`].
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// A byte range in one file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Span {
    /// File the range belongs to.
    pub file: FileId,
    /// Start byte offset.
    pub start: u32,
    /// End byte offset, exclusive.
    pub end: u32,
}

impl Span {
    /// Span of `start..end` in `file`.
    pub fn new(file: FileId, start: usize, end: usize) -> Span {
        Span {
            file,
            start: start as u32,
            end: end as u32,
        }
    }

    /// Byte range of the span.
    pub fn range(self) -> Range<usize> {
        self.start as usize..self.end as usize
    }

    /// Length in bytes.
    pub fn len(self) -> usize {
        (self.end - self.start) as usize
    }

    /// Whether the span covers no bytes.
    pub fn is_empty(self) -> bool {
        self.start == self.end
    }

    /// Smallest span covering both, or `self` when the files differ.
    pub fn cover(self, other: Span) -> Span {
        if self.file != other.file {
            return self;
        }
        Span {
            file: self.file,
            start: self.start.min(other.start),
            end: self.end.max(other.end),
        }
    }
}

/// 1-based line and column; the column counts characters.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct LineCol {
    /// Line number.
    pub line: u32,
    /// Column number.
    pub col: u32,
}

/// A location as reported to users, after `` `line`` remapping.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Location {
    /// File name.
    pub name: String,
    /// Line and column.
    pub pos: LineCol,
}

#[derive(Clone, Debug)]
struct LineRemap {
    from_line: u32,
    to_line: u32,
    name: Option<String>,
}

/// One source text with its line index.
#[derive(Clone, Debug)]
pub struct SourceFile {
    name: String,
    path: Option<PathBuf>,
    text: String,
    line_starts: Vec<u32>,
    remaps: Vec<LineRemap>,
}

impl SourceFile {
    fn new(name: String, path: Option<PathBuf>, text: String) -> SourceFile {
        let mut file = SourceFile {
            name,
            path,
            text: String::new(),
            line_starts: vec![0],
            remaps: Vec::new(),
        };
        file.push_text(&text);
        file
    }

    fn push_text(&mut self, text: &str) {
        let base = self.text.len();
        self.text.push_str(text);
        for (i, b) in text.bytes().enumerate() {
            if b == b'\n' {
                self.line_starts.push((base + i + 1) as u32);
            }
        }
    }

    /// Display name: a path relative to the database's display root, or a
    /// name such as `<command line>` for text that is not a file.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Canonical path, for files loaded from disk.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Full text.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Line and column of a byte offset.
    pub fn line_col(&self, offset: usize) -> LineCol {
        let offset = offset.min(self.text.len());
        let line = self.line_starts.partition_point(|&s| s as usize <= offset) - 1;
        let start = self.line_starts[line] as usize;
        let col = match self.text.get(start..offset) {
            Some(s) => s.chars().count(),
            None => offset - start,
        };
        LineCol {
            line: line as u32 + 1,
            col: col as u32 + 1,
        }
    }

    /// 1-based line of a byte offset.
    pub fn line_of(&self, offset: usize) -> u32 {
        let offset = offset.min(self.text.len());
        self.line_starts.partition_point(|&s| s as usize <= offset) as u32
    }

    /// File name and line of a byte offset as reported to users.
    pub fn reported_line(&self, offset: usize) -> (&str, u32) {
        let line = self.line_of(offset);
        match self.remaps.iter().rev().find(|r| r.from_line <= line) {
            Some(r) => (
                r.name.as_deref().unwrap_or(&self.name),
                r.to_line.saturating_add(line - r.from_line),
            ),
            None => (&self.name, line),
        }
    }

    /// Byte offset where a 1-based line starts, or the end of the text.
    pub fn line_start(&self, line: u32) -> usize {
        let idx = line.saturating_sub(1) as usize;
        self.line_starts
            .get(idx)
            .map_or(self.text.len(), |&s| s as usize)
    }

    /// Location of a byte offset as reported to users.
    pub fn location(&self, offset: usize) -> Location {
        let pos = self.line_col(offset);
        let remap = self.remaps.iter().rev().find(|r| r.from_line <= pos.line);
        match remap {
            Some(r) => Location {
                name: r.name.clone().unwrap_or_else(|| self.name.clone()),
                pos: LineCol {
                    line: r.to_line.saturating_add(pos.line - r.from_line),
                    col: pos.col,
                },
            },
            None => Location {
                name: self.name.clone(),
                pos,
            },
        }
    }
}

/// All source texts of one compilation.
#[derive(Clone, Debug, Default)]
pub struct SourceDb {
    files: Vec<SourceFile>,
    display_root: Option<PathBuf>,
    /// Loaded files by resolved path and by the paths they were loaded from.
    paths: HashMap<PathBuf, FileId>,
    /// Folders with their resolved paths.
    folders: HashMap<PathBuf, PathBuf>,
    /// Paths that are files themselves, not links to one.
    plain: HashSet<PathBuf>,
    missing: HashSet<PathBuf>,
}

impl SourceDb {
    /// An empty database.
    pub fn new() -> SourceDb {
        SourceDb::default()
    }

    /// An empty database that names files relative to `root`.
    pub fn with_display_root(root: impl Into<PathBuf>) -> SourceDb {
        let root = root.into();
        let root = root.canonicalize().unwrap_or(root);
        SourceDb {
            display_root: Some(root),
            ..SourceDb::default()
        }
    }

    /// Adds a text that does not come from disk.
    pub fn add(&mut self, name: impl Into<String>, text: impl Into<String>) -> FileId {
        let id = FileId(self.files.len() as u32);
        self.files
            .push(SourceFile::new(name.into(), None, text.into()));
        id
    }

    /// Loads a file from disk, or returns the existing id if it is loaded.
    pub fn load(&mut self, path: &Path) -> io::Result<FileId> {
        let path = absolute(path).unwrap_or_else(|_| path.to_path_buf());
        if let Some(id) = self.find(&path) {
            return Ok(id);
        }
        let canonical = self.resolve(&path)?;
        if let Some(id) = self.find(&canonical) {
            self.paths.insert(path, id);
            return Ok(id);
        }
        let bytes = fs::read(&canonical)?;
        let text = match String::from_utf8(bytes) {
            Ok(text) => text,
            Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
        };
        if text.len() >= u32::MAX as usize {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "file is larger than 4 GiB",
            ));
        }
        let name = self.display_path(&canonical);
        let id = FileId(self.files.len() as u32);
        self.paths.insert(path, id);
        self.paths.insert(canonical.clone(), id);
        self.files
            .push(SourceFile::new(name, Some(canonical), text));
        Ok(id)
    }

    /// `path.canonicalize()`, which reads every folder of the path, with
    /// each folder resolved once.
    fn resolve(&mut self, path: &Path) -> io::Result<PathBuf> {
        // Windows and macOS also correct the case of the file name.
        if !cfg!(target_os = "linux") {
            return path.canonicalize();
        }
        let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
            return path.canonicalize();
        };
        if !self.plain.contains(path) && path.symlink_metadata()?.is_symlink() {
            return path.canonicalize();
        }
        if let Some(resolved) = self.folders.get(folder) {
            return Ok(resolved.join(name));
        }
        let resolved = folder.canonicalize()?;
        let file = resolved.join(name);
        self.folders.insert(folder.to_path_buf(), resolved);
        Ok(file)
    }

    /// Whether [`SourceDb::load`] would find something other than a folder
    /// at `path`.
    #[doc(hidden)]
    pub fn is_file(&mut self, path: &Path) -> bool {
        if self.paths.contains_key(path) || self.plain.contains(path) {
            return true;
        }
        if self.missing.contains(path) {
            return false;
        }
        match path.symlink_metadata() {
            Ok(m) if m.is_symlink() => path.metadata().is_ok_and(|m| !m.is_dir()),
            Ok(m) if !m.is_dir() => self.plain.insert(path.to_path_buf()),
            _ => {
                self.missing.insert(path.to_path_buf());
                false
            }
        }
    }

    /// The id of an already loaded file.
    pub fn find(&self, canonical: &Path) -> Option<FileId> {
        self.paths.get(canonical).copied()
    }

    /// The file with this id.
    pub fn file(&self, id: FileId) -> &SourceFile {
        &self.files[id.index()]
    }

    /// Number of files.
    pub fn len(&self) -> usize {
        self.files.len()
    }

    /// Whether no file was added.
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Text covered by a span, empty if the span does not fit the file.
    pub fn text(&self, span: Span) -> &str {
        self.file(span.file).text.get(span.range()).unwrap_or("")
    }

    /// Line and column where a span starts.
    pub fn line_col(&self, span: Span) -> LineCol {
        self.file(span.file).line_col(span.start as usize)
    }

    /// Location where a span starts, as reported to users.
    pub fn location(&self, span: Span) -> Location {
        self.file(span.file).location(span.start as usize)
    }

    /// Appends text to a file that does not come from disk and returns its span.
    pub fn append(&mut self, file: FileId, text: &str) -> Span {
        let f = &mut self.files[file.index()];
        let start = f.text.len();
        f.push_text(text);
        Span::new(file, start, f.text.len())
    }

    /// From `from_line` on, report lines of `file` as `to_line` onward, under
    /// `name` if given (`` `line``).
    pub fn add_line_remap(
        &mut self,
        file: FileId,
        from_line: u32,
        to_line: u32,
        name: Option<String>,
    ) {
        self.files[file.index()].remaps.push(LineRemap {
            from_line,
            to_line,
            name,
        });
    }

    /// A path as shown to users: relative to the display root when inside
    /// it, always with `/` separators.
    pub fn display_path(&self, path: &Path) -> String {
        let shown = self
            .display_root
            .as_deref()
            .and_then(|root| path.strip_prefix(root).ok())
            .unwrap_or(path);
        shown.to_string_lossy().replace('\\', "/")
    }
}

#[doc(hidden)]
pub mod internal {
    /// Only the part that is used is committed.
    const STACK: usize = 1 << 30;

    /// Runs `f` on a thread with a stack for the deepest trees, or on this
    /// one when no thread can be started, so how deep a design may nest does
    /// not depend on the caller's stack.
    pub fn on_large_stack<T: Send>(f: impl Fn() -> T + Sync) -> T {
        let worker = std::thread::Builder::new().stack_size(STACK);
        std::thread::scope(|scope| match worker.spawn_scoped(scope, &f) {
            Ok(handle) => handle
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
            Err(_) => f(),
        })
    }

    /// Drops `value` with the stack of [`on_large_stack`].
    pub fn drop_on_large_stack<T: Send>(value: T) {
        let worker = std::thread::Builder::new().stack_size(STACK);
        std::thread::scope(|scope| {
            // Without a thread the closure, and with it `value`, is dropped here.
            let _ = worker.spawn_scoped(scope, move || drop(value));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_col_counts_chars() {
        let mut db = SourceDb::new();
        let f = db.add("t", "ab\né x\r\nz");
        let at = |o| db.file(f).line_col(o);
        assert_eq!(at(0), LineCol { line: 1, col: 1 });
        assert_eq!(at(3), LineCol { line: 2, col: 1 });
        assert_eq!(at(6), LineCol { line: 2, col: 3 });
        assert_eq!(at(9), LineCol { line: 3, col: 1 });
        assert_eq!(at(99), LineCol { line: 3, col: 2 });
    }

    #[test]
    fn append_extends_line_index() {
        let mut db = SourceDb::new();
        let g = db.add("<generated>", "");
        let a = db.append(g, "x\n");
        let b = db.append(g, "yz");
        assert_eq!(db.text(a), "x\n");
        assert_eq!(db.text(b), "yz");
        assert_eq!(db.line_col(b), LineCol { line: 2, col: 1 });
    }

    #[test]
    fn remap_changes_reported_location() {
        let mut db = SourceDb::new();
        let f = db.add("a.v", "l1\nl2\nl3\n");
        db.add_line_remap(f, 2, 100, Some("orig.v".into()));
        let l3 = db.file(f).line_start(3);
        assert_eq!(
            db.file(f).location(l3),
            Location {
                name: "orig.v".into(),
                pos: LineCol { line: 101, col: 1 }
            }
        );
        assert_eq!(db.file(f).location(0).name, "a.v");
    }

    #[test]
    fn text_out_of_range_is_empty() {
        let mut db = SourceDb::new();
        let f = db.add("t", "abc");
        assert_eq!(db.text(Span::new(f, 1, 9)), "");
        assert_eq!(db.text(Span::new(f, 1, 3)), "bc");
    }
}
