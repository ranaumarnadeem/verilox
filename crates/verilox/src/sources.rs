// SPDX-License-Identifier: Apache-2.0
use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use verilox_syntax::{Define, KeywordVersion};

use crate::CompileError;

/// What to compile. Start from `Sources::default()` and set fields.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Sources {
    /// Source files, in order.
    pub files: Vec<PathBuf>,
    /// Source text that is not in a file, as name and text, read after
    /// `files`. Diagnostics and locations use the name.
    pub texts: Vec<(String, String)>,
    /// Library files (`-v`): their modules resolve instances but are never
    /// tops.
    pub libraries: Vec<PathBuf>,
    /// Directories searched by `` `include``.
    pub include_dirs: Vec<PathBuf>,
    /// Predefined macros.
    pub defines: Vec<Define>,
    /// Keyword set; the default is IEEE 1800-2023.
    pub keywords: KeywordVersion,
    /// Report verification constructs as errors.
    pub strict: bool,
    /// Top modules; empty to pick every module that is never instantiated.
    pub tops: Vec<String>,
    /// Treat undefined modules as black-box cells.
    pub blackbox_unknown: bool,
    /// Elaborate what is inside every instance, the default; see
    /// [`elab::Options::expand`](crate::elab::Options::expand).
    pub expand: bool,
}

impl Default for Sources {
    fn default() -> Sources {
        Sources {
            files: Vec::new(),
            texts: Vec::new(),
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

impl Sources {
    /// Adds what a file list names, as other tools read it with `-f`: source
    /// files, and the options `+incdir+DIR`, `+define+NAME=VALUE`, `-I DIR`,
    /// `-D NAME=VALUE`, `-v LIBRARY`, `--top NAME` and `-f LIST`. Other
    /// options are ignored. Paths are relative to the folder of the list, and
    /// `$NAME`, `${NAME}` and `$(NAME)` stand for environment variables.
    pub fn read_file_list(&mut self, path: impl AsRef<Path>) -> Result<(), CompileError> {
        self.read_list(path.as_ref(), &mut Vec::new())
    }

    fn read_list(&mut self, path: &Path, open: &mut Vec<PathBuf>) -> Result<(), CompileError> {
        let failed = |source| CompileError::Read {
            path: path.to_path_buf(),
            source,
        };
        let canonical = path.canonicalize().map_err(failed)?;
        if open.contains(&canonical) {
            return Err(failed(io::Error::new(
                io::ErrorKind::InvalidData,
                "file list includes itself",
            )));
        }
        let text = fs::read(path).map_err(failed)?;
        open.push(canonical);
        let base = path.parent().unwrap_or(Path::new(""));
        let variable = |name: &str| env::var(name).ok();
        let mut words = words(&String::from_utf8_lossy(&text))
            .into_iter()
            .map(|w| expand(&w, &variable));
        while let Some(word) = words.next() {
            if self.plus_argument(&word, base) {
                continue;
            }
            let glued = |option: &str| {
                let rest = word.strip_prefix(option)?;
                Some(rest.to_string()).filter(|r| !r.is_empty())
            };
            match word.as_str() {
                "-f" | "-F" => {
                    if let Some(list) = words.next() {
                        self.read_list(&base.join(list), open)?;
                    }
                }
                "-v" => self.libraries.extend(words.next().map(|w| base.join(w))),
                "--top" | "-top" | "--top-module" => self.tops.extend(words.next()),
                "-y" => _ = words.next(),
                "-I" | "-incdir" => self.include_dirs.extend(words.next().map(|w| base.join(w))),
                "-D" | "-define" => self.defines.extend(words.next().map(|w| define(&w))),
                _ if !word.starts_with('-') => self.files.push(base.join(&word)),
                _ => {
                    self.include_dirs.extend(glued("-I").map(|d| base.join(d)));
                    self.defines.extend(glued("-D").map(|d| define(&d)));
                }
            }
        }
        open.pop();
        Ok(())
    }

    /// Applies `+incdir+` and `+define+` with folders relative to `base`;
    /// whether `argument` is an option that starts with `+`.
    pub(crate) fn plus_argument(&mut self, argument: &str, base: &Path) -> bool {
        let parts = |rest: &str| -> Vec<String> {
            let parts = rest.split('+').filter(|s| !s.is_empty());
            parts.map(str::to_string).collect()
        };
        if let Some(rest) = argument.strip_prefix("+incdir+") {
            let dirs = parts(rest).into_iter().map(|d| base.join(d));
            self.include_dirs.extend(dirs);
        } else if let Some(rest) = argument.strip_prefix("+define+") {
            self.defines.extend(parts(rest).iter().map(|d| define(d)));
        }
        argument.starts_with('+')
    }
}

pub(crate) fn define(text: &str) -> Define {
    let (name, value) = match text.split_once('=') {
        Some((name, value)) => (name, Some(value.to_string())),
        None => (text, None),
    };
    Define {
        name: name.to_string(),
        value,
    }
}

/// The words of a file list, without comments and the quotes around a word.
fn words(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text.trim_start();
    while let Some(first) = rest.chars().next() {
        if rest.starts_with("//") || first == '#' {
            rest = rest.split_once('\n').map_or("", |(_, after)| after);
        } else if let Some(comment) = rest.strip_prefix("/*") {
            rest = comment.split_once("*/").map_or("", |(_, after)| after);
        } else {
            let mut quoted = false;
            let end = rest.find(|c: char| {
                quoted ^= c == '"';
                c.is_whitespace() && !quoted
            });
            let (word, after) = rest.split_at(end.unwrap_or(rest.len()));
            let inner = word.strip_prefix('"').and_then(|w| w.strip_suffix('"'));
            out.push(inner.unwrap_or(word).to_string());
            rest = after;
        }
        rest = rest.trim_start();
    }
    out
}

/// `text` with the environment variables that are set replaced.
fn expand(text: &str, variable: &dyn Fn(&str) -> Option<String>) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('$') {
        out.push_str(before);
        let close = match after.chars().next() {
            Some('{') => Some('}'),
            Some('(') => Some(')'),
            _ => None,
        };
        let (name, end) = match close.and_then(|c| after.find(c)) {
            Some(end) => (&after[1..end], end + 1),
            None => {
                let part = |c: char| c.is_ascii_alphanumeric() || c == '_';
                let end = after.find(|c| !part(c)).unwrap_or(after.len());
                (&after[..end], end)
            }
        };
        match variable(name).filter(|_| !name.is_empty()) {
            Some(value) => out.push_str(&value),
            None => {
                out.push('$');
                out.push_str(&after[..end]);
            }
        }
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::{expand, words};

    #[test]
    fn words_of_a_list() {
        let text = "a.v b//c.v // d.v\n# e.v\n/* f.v\ng.v */ \"h i.v\" -DX=\"1 2\"\n";
        assert_eq!(words(text), ["a.v", "b//c.v", "h i.v", "-DX=\"1 2\""]);
    }

    #[test]
    fn environment_variables() {
        let set = |name: &str| (name == "R").then(|| "/r".to_string());
        let text = "$R/a ${R}/b $(R)/c $S/d ${S}/e $ ${R";
        assert_eq!(expand(text, &set), "/r/a /r/b /r/c $S/d ${S}/e $ ${R");
    }
}
