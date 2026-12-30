// SPDX-License-Identifier: Apache-2.0
//! Edits to the source files of a compiled design that keep all text they
//! do not change, formatting and comments included.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use verilox_elab::Direction;
use verilox_hir::internal as ast;
use verilox_hir::{DefKind, Definition, Library};
use verilox_span::internal::on_large_stack;
use verilox_span::{FileId, SourceDb, Span};
use verilox_syntax::{
    KeywordVersion, Options, Parse, ParseOptions, Preprocessed, SyntaxKind, SyntaxNode, SyntaxToken,
};

use crate::Compiled;
use replace::{ends_with_crlf, uses, Changed, Group, Names};

mod replace;

/// A design's sources with their syntax trees open.
struct Opened<'a> {
    db: &'a SourceDb,
    library: Library,
}

impl Opened<'_> {
    fn new(c: &Compiled) -> Opened<'_> {
        Opened {
            db: &c.db,
            library: c.library(),
        }
    }
}

/// Why a [`Rewriter`] refused an edit.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum RewriteError {
    /// No module or interface has this name.
    UnknownModule(String),
    /// The module's own scope declares no such name.
    #[non_exhaustive]
    UnknownName {
        /// The module.
        module: String,
        /// The name.
        name: String,
    },
    /// The module has no port of this name.
    #[non_exhaustive]
    NotAPort {
        /// The module.
        module: String,
        /// The name.
        name: String,
    },
    /// The module already declares the name, or a scope in it does where
    /// the renamed name is used.
    #[non_exhaustive]
    AlreadyDeclared {
        /// The module.
        module: String,
        /// The name.
        name: String,
    },
    /// The module already uses the name for something declared outside it.
    #[non_exhaustive]
    NameInUse {
        /// The module.
        module: String,
        /// The name.
        name: String,
    },
    /// Not a simple identifier, or a keyword.
    InvalidName(String),
    /// Text that does not parse where it would go.
    InvalidText(String),
    /// The edit would change text that a macro expansion produced.
    InMacro(String),
    /// An instance connects the module's ports by position.
    #[non_exhaustive]
    PositionalConnection {
        /// The module that contains the instance.
        module: String,
        /// The instance.
        instance: String,
    },
    /// An instance connects the module's ports with `.*`.
    #[non_exhaustive]
    WildcardConnection {
        /// The module that contains the instance.
        module: String,
        /// The instance.
        instance: String,
    },
    /// Two edits change the same text of this file.
    Overlap(PathBuf),
    /// The text of an edit has this name, which another edit renames.
    EditOrder(String),
    /// An edited file has a syntax error that it did not have before.
    #[non_exhaustive]
    BrokenSyntax {
        /// The file.
        path: PathBuf,
        /// The line in the new text.
        line: u32,
        /// The error.
        message: String,
    },
    /// The file is not UTF-8, so its new text would not keep all its bytes.
    NotUtf8(PathBuf),
    /// An edit the rewriter cannot make, described.
    Unsupported(String),
}

impl fmt::Display for RewriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RewriteError::UnknownModule(m) => write!(f, "module '{m}' is not defined"),
            RewriteError::UnknownName { module, name } => {
                write!(f, "module '{module}' does not declare '{name}'")
            }
            RewriteError::NotAPort { module, name } => {
                write!(f, "module '{module}' has no port '{name}'")
            }
            RewriteError::AlreadyDeclared { module, name } => {
                write!(f, "'{name}' is already declared in module '{module}'")
            }
            RewriteError::NameInUse { module, name } => {
                write!(f, "module '{module}' already uses '{name}'")
            }
            RewriteError::InvalidName(n) => write!(f, "'{n}' is not a valid identifier"),
            RewriteError::InvalidText(t) => write!(f, "'{t}' does not parse here"),
            RewriteError::InMacro(m) => {
                write!(f, "the edit changes text produced by macro '{m}'")
            }
            RewriteError::PositionalConnection { module, instance } => write!(
                f,
                "instance '{instance}' in module '{module}' connects ports by position"
            ),
            RewriteError::WildcardConnection { module, instance } => write!(
                f,
                "instance '{instance}' in module '{module}' connects ports with '.*'"
            ),
            RewriteError::Overlap(p) => {
                write!(f, "two edits change the same text of {}", p.display())
            }
            RewriteError::EditOrder(n) => write!(
                f,
                "another edit renames '{n}', which this text uses: finish one before the other"
            ),
            RewriteError::BrokenSyntax {
                path,
                line,
                message,
            } => write!(
                f,
                "{} would not parse in line {line}: {message}",
                path.display()
            ),
            RewriteError::NotUtf8(p) => write!(f, "{} is not UTF-8", p.display()),
            RewriteError::Unsupported(what) => write!(f, "{what} is not supported"),
        }
    }
}

impl std::error::Error for RewriteError {}

/// Collects edits to the source files of a [`Compiled`] design and applies
/// them in [`Rewriter::finish`], which returns the edited text and writes
/// nothing. Pass the same design to every method. A method that returns an
/// error records none of its edits.
#[derive(Clone, Debug, Default)]
pub struct Rewriter {
    edits: Vec<Edit>,
    ports: Vec<NewPort>,
    removed: Vec<(String, String)>,
    /// Module, old name and new name of each rename.
    renamed: Vec<(String, String, String)>,
    /// The edits that replace a node, by their position in `edits`.
    replaced: Vec<(usize, Group)>,
    /// The names in each new text, with the module it is in.
    texts: Vec<(String, Names)>,
    /// Files that are part of the design more than once.
    twice: Option<Arc<HashSet<FileId>>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Edit {
    file: FileId,
    start: usize,
    end: usize,
    text: String,
}

impl Edit {
    fn overlaps(&self, other: &Edit) -> bool {
        self.file == other.file && self.start < other.end && other.start < self.end
    }
}

#[derive(Clone, Debug)]
struct NewPort {
    module: String,
    name: String,
    decl: String,
}

impl Rewriter {
    /// A rewriter with no edits.
    pub fn new() -> Rewriter {
        Rewriter::default()
    }

    /// Renames `old`, declared in the own scope of `module`, to `new`: the
    /// declaration, every reference in the module that resolves to it,
    /// matching end labels, and hierarchical references from any module
    /// whose path leads into the module through instances, generate blocks
    /// or its name, `defparam`s included. For a port or parameter it also
    /// renames the named connections and parameter overrides that name it
    /// in instances of the module. Identifiers inside verification
    /// constructs, which are not parsed, are renamed by spelling.
    pub fn rename(
        &mut self,
        c: &Compiled,
        module: &str,
        old: &str,
        new: &str,
    ) -> Result<(), RewriteError> {
        if self.adds(module, new) {
            return Err(already_declared(module, new));
        }
        if self
            .texts
            .iter()
            .any(|(m, names)| uses(m, names, module, old))
        {
            return Err(RewriteError::EditOrder(old.into()));
        }
        let edits = on_large_stack(|| {
            let c = &Opened::new(c);
            if self.removed.iter().any(|(m, p)| m == module && p == old) {
                let file = find_module(c, module)?.file;
                return Err(RewriteError::Overlap(path_of(c.db, file)));
            }
            let edits = renamed(c, module, old, new)?;
            self.check_overlap(c, &edits)?;
            let removals = self.removals(c)?;
            match edits
                .iter()
                .find(|e| removals.iter().any(|o| o.overlaps(e)))
            {
                Some(e) => Err(RewriteError::Overlap(path_of(c.db, e.file))),
                None => Ok(edits),
            }
        })?;
        self.edits.extend(edits);
        self.renamed.push((module.into(), old.into(), new.into()));
        Ok(())
    }

    /// Whether an earlier edit gives something in `module` this name.
    fn adds(&self, module: &str, name: &str) -> bool {
        self.renamed
            .iter()
            .any(|(m, _, n)| m == module && n == name)
            || self
                .ports
                .iter()
                .any(|p| p.module == module && p.name == name)
    }

    fn check_overlap(&self, c: &Opened, edits: &[Edit]) -> Result<(), RewriteError> {
        let clash = |e: &&Edit| self.edits.iter().any(|o| o != *e && o.overlaps(e));
        match edits.iter().find(clash) {
            Some(e) => Err(RewriteError::Overlap(path_of(c.db, e.file))),
            None => Ok(()),
        }
    }

    /// Adds a port to the header of `module` in the header's style: an
    /// ANSI entry, or a list entry plus a declaration after the last port
    /// declaration. `ty` is the data type text, such as `logic [7:0]`, or
    /// empty. Instances of the module are not changed: one with `.*`
    /// connects the port to the signal of its name.
    pub fn add_port(
        &mut self,
        c: &Compiled,
        module: &str,
        direction: Direction,
        ty: &str,
        name: &str,
    ) -> Result<(), RewriteError> {
        check_name(name)?;
        on_large_stack(|| {
            let c = &Opened::new(c);
            let def = find_module(c, module)?;
            if self.adds(module, name) || declared(&def.node).iter().any(|n| n == name) {
                return Err(already_declared(module, name));
            }
            Renamer::new(c, module, "", name).walk(&def.node, false)
        })?;
        let dir = match direction {
            Direction::In => "input",
            Direction::Out => "output",
            Direction::InOut => "inout",
            Direction::Ref => "ref",
            Direction::Interface => return Err(unsupported("adding an interface port")),
        };
        let ty = ty.trim();
        let decl = if ty.is_empty() {
            format!("{dir} {name}")
        } else {
            format!("{dir} {ty} {name}")
        };
        if !ty.contains('`') && !parses(&format!("module __verilox_rewrite ({decl});\nendmodule\n"))
        {
            return Err(RewriteError::InvalidText(ty.into()));
        }
        self.ports.push(NewPort {
            module: module.into(),
            name: name.into(),
            decl,
        });
        Ok(())
    }

    /// Removes a port from the header of `module`, with its declaration in a
    /// non-ANSI module, and its named connections in every instance of the
    /// module. Uses of the port inside the module are left as they are.
    pub fn remove_port(
        &mut self,
        c: &Compiled,
        module: &str,
        name: &str,
    ) -> Result<(), RewriteError> {
        let c = &Opened::new(c);
        let def = find_module(c, module)?;
        if self
            .renamed
            .iter()
            .any(|(m, o, _)| m == module && o == name)
        {
            return Err(RewriteError::Overlap(path_of(c.db, def.file)));
        }
        let mut names = self.removed_from(module);
        if names.contains(&name) {
            return Err(RewriteError::NotAPort {
                module: module.into(),
                name: name.into(),
            });
        }
        names.push(name);
        let edits = removal(c, module, &names)?;
        self.check_overlap(c, &edits)?;
        self.removed.push((module.into(), name.into()));
        Ok(())
    }

    fn removed_from(&self, module: &str) -> Vec<&str> {
        self.removed
            .iter()
            .filter(|(m, _)| m == module)
            .map(|(_, p)| p.as_str())
            .collect()
    }

    /// The edits of all removed ports. Neighbours go in one edit, so they
    /// are made together.
    fn removals(&self, c: &Opened) -> Result<Vec<Edit>, RewriteError> {
        let mut modules: Vec<&str> = self.removed.iter().map(|(m, _)| m.as_str()).collect();
        modules.sort_unstable();
        modules.dedup();
        let mut edits = Vec::new();
        for m in modules {
            edits.extend(removal(c, m, &self.removed_from(m))?);
        }
        Ok(edits)
    }

    /// Inserts `text`, one or more module items, before the end keyword of
    /// `module`, each line indented like the module's last item.
    pub fn insert(&mut self, c: &Compiled, module: &str, text: &str) -> Result<(), RewriteError> {
        let names = Rewriter::text_names(c, text);
        self.check_names(module, &names)?;
        let c = &Opened::new(c);
        let def = find_module(c, module)?;
        let m = &def.node;
        if !text.contains('`')
            && !parses(&format!("module __verilox_rewrite;\n{text}\nendmodule\n"))
        {
            return Err(RewriteError::InvalidText(text.trim().into()));
        }
        let end = ast::tokens(m)
            .last()
            .ok_or_else(|| unsupported("a module without an end keyword"))?;
        let span = plain(c, &end)?;
        let src = c.db.file(span.file).text();
        let at = span.start as usize;
        let last_item = m.children().filter(|n| {
            !matches!(
                n.kind(),
                SyntaxKind::Name
                    | SyntaxKind::ParamPortList
                    | SyntaxKind::PortList
                    | SyntaxKind::NonAnsiPortList
                    | SyntaxKind::EndLabel
            )
        });
        let indent = match last_item.last().and_then(|n| source_start(c, &n)) {
            Some(s) if s.file == span.file => indent_at(src, s.start as usize).to_string(),
            _ => format!("{}  ", indent_at(src, at)),
        };
        let mut body: String = text
            .lines()
            .map(|l| {
                if l.trim().is_empty() {
                    "\n".to_string()
                } else {
                    format!("{indent}{l}\n")
                }
            })
            .collect();
        let (start, end) = if starts_line(src, at) {
            (line_start(src, at), line_start(src, at))
        } else {
            body.insert(0, '\n');
            (src[..at].trim_end_matches([' ', '\t']).len(), at)
        };
        self.texts.push((module.into(), names));
        self.edits.push(Edit {
            file: span.file,
            start,
            end,
            text: body,
        });
        Ok(())
    }

    /// Applies the edits and returns every changed file with its new text,
    /// in the order the files were loaded. Added lines end like the file's
    /// first line. After a [`Rewriter::replace`] the new files are read again,
    /// and one with a new syntax error is an error.
    pub fn finish(mut self, c: &Compiled) -> Result<Vec<(PathBuf, String)>, RewriteError> {
        let opened = &Opened::new(c);
        self.edits.extend(self.removals(opened)?);
        let ports = std::mem::take(&mut self.ports);
        let mut modules: Vec<&str> = Vec::new();
        for p in &ports {
            if !modules.contains(&p.module.as_str()) {
                modules.push(&p.module);
            }
        }
        for m in modules {
            let new: Vec<&NewPort> = ports.iter().filter(|p| p.module == m).collect();
            self.port_edits(opened, m, &new)?;
        }
        let mut by_file: BTreeMap<usize, Vec<&Edit>> = BTreeMap::new();
        for e in &self.edits {
            by_file.entry(e.file.index()).or_default().push(e);
        }
        let mut out = Vec::new();
        for mut edits in by_file.into_values() {
            let file = edits[0].file;
            edits.sort_by_key(|e| (e.start, e.end));
            edits.dedup();
            if edits.windows(2).any(|w| w[1].start < w[0].end) {
                return Err(RewriteError::Overlap(path_of(&c.db, file)));
            }
            if !c.db.file(file).is_utf8() {
                return Err(RewriteError::NotUtf8(path_of(&c.db, file)));
            }
            let src = c.db.file(file).text();
            let crlf = ends_with_crlf(src);
            let mut text = String::with_capacity(src.len());
            let mut starts = HashMap::new();
            let mut pos = 0;
            for e in &edits {
                text.push_str(&src[pos..e.start]);
                starts.insert((e.start, e.end), text.len());
                text.push_str(&with_line_ends(&e.text, crlf));
                pos = e.end;
            }
            text.push_str(&src[pos..]);
            out.push(Changed { file, text, starts });
        }
        if !self.replaced.is_empty() {
            on_large_stack(|| self.check_result(c, &out))?;
        }
        let named = out.into_iter().map(|n| (path_of(&c.db, n.file), n.text));
        Ok(named.collect())
    }

    fn port_edits(
        &mut self,
        c: &Opened,
        module: &str,
        new: &[&NewPort],
    ) -> Result<(), RewriteError> {
        let def = find_module(c, module)?;
        let m = &def.node;
        let removed: Vec<String> = self
            .removed
            .iter()
            .filter(|(r, _)| r == module)
            .map(|(_, p)| p.clone())
            .collect();
        let kept = |name: Option<String>| name.is_none_or(|n| !removed.contains(&n));
        if let Some(list) = ast::child(m, SyntaxKind::PortList) {
            let items: Vec<SyntaxNode> = ast::children(&list, SyntaxKind::AnsiPort)
                .filter(|p| kept(ast::name_of(p)))
                .collect();
            let texts: Vec<&str> = new.iter().map(|p| p.decl.as_str()).collect();
            self.append(c, &list, &items, &texts)
        } else if let Some(list) = ast::child(m, SyntaxKind::NonAnsiPortList) {
            let items: Vec<SyntaxNode> = ast::children(&list, SyntaxKind::NonAnsiPort)
                .filter(|p| kept(first_ident(p)))
                .collect();
            let names: Vec<&str> = new.iter().map(|p| p.name.as_str()).collect();
            self.append(c, &list, &items, &names)?;
            let anchor = m
                .children()
                .filter(|n| {
                    n.kind() == SyntaxKind::PortDecl
                        && ast::children(n, SyntaxKind::Declarator).any(|d| kept(ast::name_of(&d)))
                })
                .last()
                .and_then(|n| last_significant(&n))
                .or_else(|| header_semicolon(m))
                .ok_or_else(|| unsupported("a module header without ';'"))?;
            let span = plain(c, &anchor)?;
            let src = c.db.file(span.file).text();
            let end = span.end as usize;
            let indent = m
                .children()
                .find(|n| {
                    !matches!(
                        n.kind(),
                        SyntaxKind::Name | SyntaxKind::ParamPortList | SyntaxKind::NonAnsiPortList
                    )
                })
                .and_then(|n| source_start(c, &n))
                .filter(|s| s.file == span.file && starts_line(src, s.start as usize))
                .map_or_else(
                    || "  ".to_string(),
                    |s| indent_at(src, s.start as usize).to_string(),
                );
            let at = match line_rest(src, end) {
                Some(rest) => end + rest.trim_end_matches('\r').len(),
                None => end,
            };
            let text: String = new
                .iter()
                .map(|p| format!("\n{indent}{};", p.decl))
                .collect();
            self.edits.push(Edit {
                file: span.file,
                start: at,
                end: at,
                text,
            });
            Ok(())
        } else {
            let semi =
                header_semicolon(m).ok_or_else(|| unsupported("a module header without ';'"))?;
            let span = plain(c, &semi)?;
            let decls: Vec<&str> = new.iter().map(|p| p.decl.as_str()).collect();
            self.edits.push(Edit {
                file: span.file,
                start: span.start as usize,
                end: span.start as usize,
                text: format!(" ({})", decls.join(", ")),
            });
            Ok(())
        }
    }

    /// Appends `texts` to a port list in its style: inline, or one entry per
    /// line with the indentation of the existing entries.
    fn append(
        &mut self,
        c: &Opened,
        list: &SyntaxNode,
        items: &[SyntaxNode],
        texts: &[&str],
    ) -> Result<(), RewriteError> {
        let lparen = ast::token(list, SyntaxKind::LParen)
            .ok_or_else(|| unsupported("a port list without '('"))?;
        let lp = plain(c, &lparen)?;
        let (Some(first), Some(last)) = (items.first(), items.last()) else {
            self.edits.push(Edit {
                file: lp.file,
                start: lp.end as usize,
                end: lp.end as usize,
                text: texts.join(", "),
            });
            return Ok(());
        };
        let first = plain(
            c,
            &first_significant(first).ok_or_else(|| unsupported("an empty port"))?,
        )?;
        let last_start = plain(
            c,
            &first_significant(last).ok_or_else(|| unsupported("an empty port"))?,
        )?;
        let last_end = plain(
            c,
            &last_significant(last).ok_or_else(|| unsupported("an empty port"))?,
        )?;
        let file = lp.file;
        let src = c.db.file(file).text();
        let end = last_end.end as usize;
        // LRM 5.6.1: only white space ends an escaped name.
        let gap = match last_significant(last) {
            Some(t) if t.kind() == SyntaxKind::EscapedIdent => " ",
            _ => "",
        };
        let multiline =
            first.file == file && src[lp.end as usize..first.start as usize].contains('\n');
        if !multiline {
            let text: String = texts.iter().map(|t| format!("{gap}, {t}")).collect();
            self.edits.push(Edit {
                file,
                start: end,
                end,
                text,
            });
            return Ok(());
        }
        let indent = indent_at(src, last_start.start as usize);
        let close = ast::token(list, SyntaxKind::RParen)
            .and_then(|t| c.library.token_span(&t))
            .map_or(src.len(), |s| s.start as usize);
        // The comma before a removed port goes with that port.
        let comma = last_significant(last).and_then(|t| significant_after(&t));
        let comma = comma.filter(|t| t.kind() == SyntaxKind::Comma);
        let after = match comma {
            Some(t) => plain(c, &t)?.end as usize,
            None => end,
        };
        match line_rest(src, after).map(|rest| after + rest.len()) {
            Some(nl) if nl < close => {
                self.edits.push(Edit {
                    file,
                    start: end,
                    end,
                    text: format!("{gap},"),
                });
                let lines: Vec<String> = texts.iter().map(|t| format!("{indent}{t}")).collect();
                self.edits.push(Edit {
                    file,
                    start: nl + 1,
                    end: nl + 1,
                    text: format!("{}\n", lines.join(",\n")),
                });
            }
            _ => {
                let text: String = texts
                    .iter()
                    .map(|t| format!("{gap},\n{indent}{t}"))
                    .collect();
                self.edits.push(Edit {
                    file,
                    start: end,
                    end,
                    text,
                });
            }
        }
        Ok(())
    }
}

fn with_line_ends(text: &str, crlf: bool) -> String {
    let text = text.replace("\r\n", "\n");
    match crlf {
        true => text.replace('\n', "\r\n"),
        false => text,
    }
}

/// The edits that remove the ports `names` of `module`.
fn removal(c: &Opened, module: &str, names: &[&str]) -> Result<Vec<Edit>, RewriteError> {
    let m = &find_module(c, module)?.node;
    let gone = |n: Option<String>| n.is_some_and(|n| names.contains(&n.as_str()));
    let mut edits = Vec::new();
    for name in names {
        if !port_names(m).iter().any(|n| n == name) {
            return Err(RewriteError::NotAPort {
                module: module.into(),
                name: (*name).into(),
            });
        }
    }
    if let Some(list) = ast::child(m, SyntaxKind::PortList) {
        let ports: Vec<SyntaxNode> = ast::children(&list, SyntaxKind::AnsiPort).collect();
        for (i, j) in runs(&ports, |p| gone(ast::name_of(p))) {
            edits.extend(remove_ansi_ports(c, &ports, i, j)?);
        }
    } else if let Some(list) = ast::child(m, SyntaxKind::NonAnsiPortList) {
        let ports: Vec<SyntaxNode> = ast::children(&list, SyntaxKind::NonAnsiPort).collect();
        if ports.iter().any(|p| {
            gone(port_name(p))
                && (ast::has_token(p, SyntaxKind::Dot)
                    || p.first_child().map(|e| e.kind()) != Some(SyntaxKind::NameExpr))
        }) {
            return Err(unsupported("removing a port that is an expression"));
        }
        for (i, j) in runs(&ports, |p| gone(port_name(p))) {
            edits.extend(remove_items(c, &ports, i, j)?);
        }
        for decl in m.children().filter(|n| {
            matches!(
                n.kind(),
                SyntaxKind::PortDecl | SyntaxKind::NetDecl | SyntaxKind::DataDecl
            )
        }) {
            let items: Vec<SyntaxNode> = ast::children(&decl, SyntaxKind::Declarator).collect();
            for (i, j) in runs(&items, |d| gone(ast::name_of(d))) {
                if j + 1 - i == items.len() {
                    edits.push(remove_lines(c, &decl)?);
                } else {
                    edits.extend(remove_items(c, &items, i, j)?);
                }
            }
        }
    }
    for (parent, inst) in instances_of(c, module) {
        for hi in ast::children(&inst, SyntaxKind::HierInstance) {
            let Some(args) = ast::child(&hi, SyntaxKind::ArgList) else {
                continue;
            };
            let items: Vec<SyntaxNode> = args.children().collect();
            if items.iter().any(|a| a.kind() == SyntaxKind::OrderedArg) {
                return Err(RewriteError::PositionalConnection {
                    module: parent.name.clone(),
                    instance: ast::name_of(&hi).unwrap_or_default(),
                });
            }
            let named = |a: &SyntaxNode| a.kind() == SyntaxKind::NamedArg && gone(ast::name_of(a));
            for (i, j) in runs(&items, named) {
                edits.extend(remove_items(c, &items, i, j)?);
            }
        }
    }
    Ok(edits)
}

/// First and last index of each run of items that `pick` takes.
fn runs(items: &[SyntaxNode], pick: impl Fn(&SyntaxNode) -> bool) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    for (k, item) in items.iter().enumerate() {
        match out.last_mut() {
            _ if !pick(item) => {}
            Some((_, j)) if *j + 1 == k => *j = k,
            _ => out.push((k, k)),
        }
    }
    out
}

/// The edits that rename `old` of `module` to `new`.
fn renamed(c: &Opened, module: &str, old: &str, new: &str) -> Result<Vec<Edit>, RewriteError> {
    let def = find_module(c, module)?;
    check_name(new)?;
    let names = declared(&def.node);
    if !names.iter().any(|n| n == old) {
        return Err(RewriteError::UnknownName {
            module: module.into(),
            name: old.into(),
        });
    }
    if names.iter().any(|n| n == new) {
        return Err(already_declared(module, new));
    }
    // LRM 27.6: a declared genblk<n> changes the names of unnamed blocks.
    let numbered = |n: &str| {
        n.strip_prefix("genblk")
            .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
    };
    if numbered(old) || numbered(new) {
        return Err(unsupported(
            "renaming with a name of unnamed generate blocks",
        ));
    }
    // LRM 6.19.2: `B[2]` declares B0 and B1.
    for e in def.node.descendants() {
        if e.kind() != SyntaxKind::Enumerator || !ast::has_token(&e, SyntaxKind::LBracket) {
            continue;
        }
        let base = ast::name_of(&e).unwrap_or_default();
        if base == old {
            return Err(unsupported("renaming a range of enum names"));
        }
        let index = new.strip_prefix(base.as_str()).unwrap_or_default();
        if !index.is_empty() && index.bytes().all(|b| b.is_ascii_digit()) {
            return Err(already_declared(module, new));
        }
    }
    let mut r = Renamer::new(c, module, old, new);
    r.walk(&def.node, false)?;
    let port = is_port(&def.node, old);
    let param = is_param(&def.node, old);
    if port || param {
        r.instances(module, port, param)?;
    }
    r.modport_uses(&def.node)?;
    r.binds()?;
    r.hierarchical()?;
    r.shared_text()?;
    Ok(r.edits)
}

struct Renamer<'a> {
    c: &'a Opened<'a>,
    module: &'a str,
    old: &'a str,
    new: &'a str,
    edits: Vec<Edit>,
    /// Unit and offset of every renamed token.
    tokens: HashSet<(usize, u32)>,
    /// Whether an edit lies in a macro argument or an included file, whose
    /// text can stand for more than one token.
    shared: bool,
}

impl<'a> Renamer<'a> {
    fn new(c: &'a Opened<'a>, module: &'a str, old: &'a str, new: &'a str) -> Renamer<'a> {
        Renamer {
            c,
            module,
            old,
            new,
            edits: Vec::new(),
            tokens: HashSet::new(),
            shared: false,
        }
    }

    /// Renames inside `node`. `clash` is set inside scopes that declare the
    /// new name, where a renamed reference would bind to that declaration.
    fn walk(&mut self, node: &SyntaxNode, clash: bool) -> Result<(), RewriteError> {
        let labelled = is_scope(node.kind()) || is_definition(node.kind());
        for ch in node.children() {
            match ch.kind() {
                k if is_scope(k) => self.scope(&ch, clash)?,
                SyntaxKind::Name if labelled => {}
                SyntaxKind::EndLabel => {}
                SyntaxKind::Name => self.name(&ch, clash)?,
                SyntaxKind::NameExpr | SyntaxKind::TypeName => self.reference(&ch, clash)?,
                SyntaxKind::VerifSkip | SyntaxKind::SpecifyBlock => self.verif(&ch, clash)?,
                SyntaxKind::WildcardArg => self.wildcard(&ch, clash)?,
                _ => self.walk(&ch, clash)?,
            }
        }
        Ok(())
    }

    /// LRM 23.3.2.4: `.*` connects each port to the signal of its name.
    fn wildcard(&mut self, arg: &SyntaxNode, clash: bool) -> Result<(), RewriteError> {
        let (Some(list), Some(inst)) = (
            arg.parent(),
            arg.ancestors()
                .find(|n| n.kind() == SyntaxKind::Instantiation),
        ) else {
            return Ok(());
        };
        let ports = ast::child(&inst, SyntaxKind::TypeName)
            .and_then(|t| ast::path_segments(&t).pop())
            .and_then(|t| self.c.library.find(&t))
            .map(|d| port_names(&d.node));
        let implied = |p: &str| {
            ports.as_ref().is_none_or(|l| l.iter().any(|n| n == p))
                && !ast::children(&list, SyntaxKind::NamedArg)
                    .any(|a| ast::name_of(&a).as_deref() == Some(p))
        };
        if ports.is_none() || (implied(self.new) && !clash) {
            let hi = list.parent().and_then(|h| ast::name_of(&h));
            return Err(RewriteError::WildcardConnection {
                module: self.module.into(),
                instance: hi.unwrap_or_default(),
            });
        }
        if !implied(self.old) {
            return Ok(());
        }
        self.check_clash(clash)?;
        let tok = first_significant(arg).ok_or_else(|| unsupported("an empty connection"))?;
        let span = plain(self.c, &tok)?;
        let port = if check_name(self.old).is_ok() {
            self.old.to_string()
        } else {
            format!("\\{} ", self.old)
        };
        self.edits.push(Edit {
            file: span.file,
            start: span.start as usize,
            end: span.start as usize,
            text: format!(".{port}({}), ", self.new),
        });
        Ok(())
    }

    fn scope(&mut self, s: &SyntaxNode, clash: bool) -> Result<(), RewriteError> {
        if let Some(label) = ast::child(s, SyntaxKind::Name) {
            if ast::name_text(&label).as_deref() == Some(self.old) {
                self.replace(&label_token(&label)?, self.new.to_string())?;
                if let Some(end) = ast::child(s, SyntaxKind::EndLabel).and_then(|e| ident_token(&e))
                {
                    self.replace(&end, self.new.to_string())?;
                }
            }
        }
        let names = declared(s);
        if names.iter().any(|n| n == self.old) {
            return Ok(());
        }
        let clash = clash || names.iter().any(|n| n == self.new);
        self.walk(s, clash)
    }

    fn name(&mut self, name: &SyntaxNode, clash: bool) -> Result<(), RewriteError> {
        if ast::name_text(name).as_deref() != Some(self.old) {
            return Ok(());
        }
        let parent = name.parent();
        match parent.as_ref().map(SyntaxNode::kind) {
            // Names of members, packages, interfaces and other modules' ports.
            Some(
                SyntaxKind::MemberExpr
                | SyntaxKind::TaggedExpr
                | SyntaxKind::TaggedPattern
                | SyntaxKind::MemberPattern
                | SyntaxKind::ImportItem
                | SyntaxKind::InterfacePortType
                | SyntaxKind::NonAnsiPort,
            ) => Ok(()),
            Some(SyntaxKind::VarPattern) => Err(unsupported("renaming a pattern variable")),
            Some(SyntaxKind::ModportPort)
                if parent
                    .as_ref()
                    .is_some_and(|p| ast::has_token(p, SyntaxKind::Dot)) =>
            {
                Err(unsupported(
                    "renaming a name that a modport expression uses",
                ))
            }
            Some(SyntaxKind::NamedArg) => {
                let arg = parent
                    .as_ref()
                    .ok_or_else(|| unsupported("a detached name"))?;
                if is_implicit(arg) && in_instance(arg) {
                    self.check_clash(clash)?;
                    let tok = label_token(name)?;
                    let text = format!("{}({})", spaced(&tok), self.new);
                    self.replace(&tok, text)
                } else {
                    Ok(())
                }
            }
            Some(SyntaxKind::Declarator)
                if parent
                    .as_ref()
                    .and_then(SyntaxNode::parent)
                    .is_some_and(|p| p.kind() == SyntaxKind::StructMember) =>
            {
                Ok(())
            }
            _ => {
                self.check_clash(clash)?;
                self.replace(&label_token(name)?, self.new.to_string())
            }
        }
    }

    fn reference(&mut self, node: &SyntaxNode, clash: bool) -> Result<(), RewriteError> {
        if ast::child(node, SyntaxKind::ScopedName).is_some()
            || node
                .parent()
                .is_some_and(|p| p.kind() == SyntaxKind::Instantiation)
        {
            return Ok(());
        }
        let Some(tok) = ident_token(node) else {
            return self.walk(node, clash);
        };
        let text = ast::ident_text(&tok);
        if text != self.old && text != self.new {
            return Ok(());
        }
        if ast::is_pattern_key(node) && is_member(self.c, &text) {
            // LRM 10.9: the key is a member of a structure or an index or
            // type of an array, which the text does not tell apart.
            let constant = find_module(self.c, self.module)
                .is_ok_and(|d| text == self.old && is_constant(&d.node, self.old));
            return if constant {
                Err(unsupported(
                    "renaming a pattern key that also names a member",
                ))
            } else {
                Ok(())
            };
        }
        if text == self.new && !clash {
            return Err(RewriteError::NameInUse {
                module: self.module.into(),
                name: self.new.into(),
            });
        }
        if text != self.old {
            return Ok(());
        }
        self.check_clash(clash)?;
        self.replace(&tok, self.new.to_string())
    }

    fn verif(&mut self, node: &SyntaxNode, clash: bool) -> Result<(), RewriteError> {
        let toks: Vec<SyntaxToken> = node
            .descendants_with_tokens()
            .filter_map(|e| e.into_token())
            .filter(|t| !t.kind().is_trivia())
            .collect();
        for (i, tok) in toks.iter().enumerate() {
            let member = i > 0 && toks[i - 1].kind() == SyntaxKind::Dot;
            if member || !matches!(tok.kind(), SyntaxKind::Ident | SyntaxKind::EscapedIdent) {
                continue;
            }
            if ast::ident_text(tok) == self.old {
                self.check_clash(clash)?;
                self.replace(tok, self.new.to_string())?;
            }
        }
        Ok(())
    }

    /// Named connections, parameter overrides and `defparam`s naming the
    /// renamed port or parameter in instances of the module.
    fn instances(&mut self, module: &str, port: bool, param: bool) -> Result<(), RewriteError> {
        let c = self.c;
        for (parent, inst) in instances_of(c, module) {
            if param {
                let overrides = ast::child(&inst, SyntaxKind::ParamValueAssign)
                    .and_then(|p| ast::child(&p, SyntaxKind::ArgList));
                for arg in overrides
                    .iter()
                    .flat_map(|l| ast::children(l, SyntaxKind::NamedArg))
                {
                    self.connection(&arg, false)?;
                }
            }
            if !port {
                continue;
            }
            for hi in ast::children(&inst, SyntaxKind::HierInstance) {
                let args = ast::child(&hi, SyntaxKind::ArgList);
                for arg in args.iter().flat_map(SyntaxNode::children) {
                    match arg.kind() {
                        SyntaxKind::NamedArg => self.connection(&arg, true)?,
                        SyntaxKind::WildcardArg => {
                            return Err(RewriteError::WildcardConnection {
                                module: parent.name.clone(),
                                instance: ast::name_of(&hi).unwrap_or_default(),
                            })
                        }
                        _ => {}
                    }
                }
            }
        }
        Ok(())
    }

    /// Hierarchical references in any module whose path leads through
    /// instances, generate blocks or a module name (LRM 23.6, 23.8) into the
    /// renamed module's own scope, `defparam` targets included.
    fn hierarchical(&mut self) -> Result<(), RewriteError> {
        let c = self.c;
        let scopes = Scopes::new(c);
        let is_called = self.subroutine();
        for d in &c.library.definitions {
            if !matches!(d.kind, DefKind::Module | DefKind::Interface) {
                continue;
            }
            // LRM 23.8.1: a call finds a function or task in a module above.
            if is_called && scopes.calls_above(d, self.old) {
                return Err(unsupported(
                    "renaming a function or task that a module below calls",
                ));
            }
            for m in d
                .node
                .descendants()
                .filter(|n| n.kind() == SyntaxKind::MemberExpr)
            {
                let first = m.first_child().and_then(|b| segments(&b));
                if d.name != self.module
                    && first.as_deref() == Some(&[self.old.to_string()][..])
                    && !in_with_clause(&m)
                    && matches!(
                        scopes.leads_to(c, &d.name, &[self.old.to_string()], self.module),
                        Lead::Unknown
                    )
                {
                    return Err(unknown_path(&m));
                }
                let Some(name) = ast::child(&m, SyntaxKind::Name) else {
                    continue;
                };
                if ast::name_text(&name).as_deref() != Some(self.old) {
                    continue;
                }
                let path = m.first_child().and_then(|b| segments(&b));
                match path.map(|p| scopes.leads_to(c, &d.name, &p, self.module)) {
                    Some(Lead::Target) => {
                        self.replace(&label_token(&name)?, self.new.to_string())?
                    }
                    Some(Lead::Unknown) if !in_with_clause(&m) => return Err(unknown_path(&m)),
                    _ => {}
                }
            }
            for v in d
                .node
                .descendants()
                .filter(|n| n.kind() == SyntaxKind::VerifSkip)
            {
                let toks: Vec<SyntaxToken> = v
                    .descendants_with_tokens()
                    .filter_map(|e| e.into_token())
                    .filter(|t| !t.kind().is_trivia())
                    .collect();
                for k in 2..toks.len() {
                    if !is_ident(&toks[k]) || ast::ident_text(&toks[k]) != self.old {
                        continue;
                    }
                    let mut path = Vec::new();
                    let mut j = k;
                    while j >= 2 && toks[j - 1].kind() == SyntaxKind::Dot && is_ident(&toks[j - 2])
                    {
                        path.push(ast::ident_text(&toks[j - 2]));
                        j -= 2;
                    }
                    path.reverse();
                    if !path.is_empty()
                        && matches!(
                            scopes.leads_to(c, &d.name, &path, self.module),
                            Lead::Target
                        )
                    {
                        self.replace(&toks[k], self.new.to_string())?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Whether the old name is that of a function or task.
    fn subroutine(&self) -> bool {
        let subroutine =
            |n: &SyntaxNode| matches!(n.kind(), SyntaxKind::FunctionDecl | SyntaxKind::TaskDecl);
        find_module(self.c, self.module).is_ok_and(|def| {
            let mut found = def.node.descendants().filter(subroutine);
            found.any(|n| ast::name_of(&n).as_deref() == Some(self.old))
        })
    }

    /// `.old(x)` becomes `.new(x)`; an implicit `.old` port connection
    /// becomes `.new(old)`.
    fn connection(&mut self, arg: &SyntaxNode, port: bool) -> Result<(), RewriteError> {
        let Some(name) = ast::child(arg, SyntaxKind::Name) else {
            return Ok(());
        };
        if ast::name_text(&name).as_deref() != Some(self.old) {
            return Ok(());
        }
        let tok = label_token(&name)?;
        let text = if port && is_implicit(arg) {
            format!("{}({})", self.new, spaced(&tok))
        } else {
            self.new.to_string()
        };
        self.replace(&tok, text)
    }

    /// The modport name in the header of a port, `ifc.old p`.
    fn modport_uses(&mut self, def: &SyntaxNode) -> Result<(), RewriteError> {
        let modport = def.descendants().any(|n| {
            n.kind() == SyntaxKind::ModportItem && ast::name_of(&n).as_deref() == Some(self.old)
        });
        if !modport {
            return Ok(());
        }
        let c = self.c;
        for d in &c.library.definitions {
            for t in d
                .node
                .descendants()
                .filter(|n| n.kind() == SyntaxKind::InterfacePortType)
            {
                let names: Vec<SyntaxNode> = ast::children(&t, SyntaxKind::Name).collect();
                let old = |n: &SyntaxNode| ast::name_text(n).as_deref() == Some(self.old);
                match names.as_slice() {
                    [i, m] if old(m) && ast::name_text(i).as_deref() == Some(self.module) => {
                        self.replace(&label_token(m)?, self.new.to_string())?
                    }
                    [m] if old(m) => {
                        return Err(unsupported(
                            "renaming a modport of a generic interface port",
                        ))
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }

    /// LRM 23.11: a `bind` connects names of the target module, which it
    /// names itself or through an instance.
    fn binds(&self) -> Result<(), RewriteError> {
        for n in self
            .c
            .library
            .units
            .iter()
            .flat_map(|u| u.root.descendants())
        {
            if n.kind() != SyntaxKind::VerifSkip || !ast::has_token(&n, SyntaxKind::KwBind) {
                continue;
            }
            let toks: Vec<SyntaxToken> = ast::tokens(&n).collect();
            let uses = |name: &str| {
                toks.iter()
                    .any(|t| is_ident(t) && ast::ident_text(t) == name)
            };
            let path = toks.get(2).is_some_and(|t| t.kind() == SyntaxKind::Dot);
            if uses(self.old) && (path || uses(self.module)) {
                return Err(unsupported("renaming a name that a bind statement uses"));
            }
        }
        Ok(())
    }

    /// Refuses a rename that would also change a token with another meaning,
    /// because both come from one macro argument or included file.
    fn shared_text(&self) -> Result<(), RewriteError> {
        if !self.shared {
            return Ok(());
        }
        let lib = &self.c.library;
        for (u, unit) in lib.units.iter().enumerate() {
            for tok in unit
                .root
                .descendants_with_tokens()
                .filter_map(|e| e.into_token())
                .filter(|t| !t.kind().is_trivia())
            {
                if self.tokens.contains(&(u, tok.text_range().start().into())) {
                    continue;
                }
                let Some(span) = lib.token_span(&tok) else {
                    continue;
                };
                let edited = self.edits.iter().any(|e| {
                    e.file == span.file
                        && e.start < span.end as usize
                        && (span.start as usize) < e.end
                });
                // LRM 22.5.1: a token pasted or quoted from an argument has
                // its place in the macro text.
                let made = lib.token_expansion(&tok).is_some_and(|x| {
                    let u = x.use_span;
                    let within = |file, at: usize| {
                        file == u.file && (u.start as usize..u.end as usize).contains(&at)
                    };
                    tok.text().contains(self.old)
                        && self.c.db.file(span.file).name() == "<generated>"
                        && !within(span.file, span.start as usize)
                        && self.edits.iter().any(|e| within(e.file, e.start))
                });
                if edited || made {
                    return Err(match lib.token_expansion(&tok) {
                        Some(e) => RewriteError::InMacro(e.name.clone()),
                        None => unsupported("renaming a name in text that other code includes"),
                    });
                }
            }
        }
        Ok(())
    }

    fn check_clash(&self, clash: bool) -> Result<(), RewriteError> {
        if clash {
            Err(RewriteError::AlreadyDeclared {
                module: self.module.into(),
                name: self.new.into(),
            })
        } else {
            Ok(())
        }
    }

    fn replace(&mut self, tok: &SyntaxToken, text: String) -> Result<(), RewriteError> {
        let c = self.c;
        let span = editable(c, tok)?;
        let unit = tok.parent().and_then(|p| c.library.unit_of(&p));
        if let Some(u) = unit {
            self.tokens.insert((u, tok.text_range().start().into()));
        }
        self.shared |= c.library.token_expansion(tok).is_some()
            || unit.is_none_or(|u| c.library.units[u].file != span.file);
        self.edits.push(Edit {
            file: span.file,
            start: span.start as usize,
            end: span.end as usize,
            text,
        });
        Ok(())
    }
}

/// Where a hierarchical path leads.
enum Lead {
    Target,
    Other,
    /// Up the hierarchy (LRM 23.8), through a generic interface port, or to
    /// different modules in different generate branches.
    Unknown,
}

/// Instances, generate block labels and other names of every module, for
/// following hierarchical paths.
struct Scopes {
    instances: HashMap<String, HashMap<String, Vec<String>>>,
    labels: HashMap<String, HashSet<String>>,
    values: HashMap<String, HashSet<String>>,
    /// Names of packages and of the compilation-unit scope.
    outside: HashSet<String>,
}

impl Scopes {
    fn new(c: &Opened) -> Scopes {
        let mut instances: HashMap<String, HashMap<String, Vec<String>>> = HashMap::new();
        let mut values: HashMap<String, HashSet<String>> = HashMap::new();
        let mut outside: HashSet<String> =
            c.library.unit_items().flat_map(|n| declared(&n)).collect();
        let mut labels: HashMap<String, HashSet<String>> = HashMap::new();
        for d in &c.library.definitions {
            let inst = instances.entry(d.name.clone()).or_default();
            let lab = labels.entry(d.name.clone()).or_default();
            let val = values.entry(d.name.clone()).or_default();
            if d.kind == DefKind::Package {
                outside.extend(declared(&d.node));
            }
            for n in d.node.descendants() {
                let generic = ast::child(&n, SyntaxKind::InterfacePortType)
                    .is_some_and(|t| ast::has_token(&t, SyntaxKind::KwInterface));
                if (declares(&n) && !generic)
                    || (is_scope(n.kind()) && n.kind() != SyntaxKind::GenerateBlock)
                {
                    val.extend(
                        ast::children(&n, SyntaxKind::Name).filter_map(|x| ast::name_text(&x)),
                    );
                }
                match n.kind() {
                    SyntaxKind::Instantiation => {
                        let ty =
                            ast::child(&n, SyntaxKind::TypeName).map(|t| ast::path_segments(&t));
                        let Some([ty]) = ty.as_deref() else {
                            continue;
                        };
                        for hi in ast::children(&n, SyntaxKind::HierInstance) {
                            if let Some(name) = ast::name_of(&hi) {
                                inst.entry(name).or_default().push(ty.clone());
                            }
                        }
                    }
                    // LRM 23.2.2.1: the body declares the ports of a list of names.
                    SyntaxKind::AnsiPort | SyntaxKind::DataDecl | SyntaxKind::PortDecl => {
                        let Some(ty) = interface_type(c, &n) else {
                            continue;
                        };
                        let declarators = ast::children(&n, SyntaxKind::Declarator);
                        let names = declarators.filter_map(|d| ast::name_of(&d));
                        for name in ast::name_of(&n).into_iter().chain(names) {
                            inst.entry(name).or_default().push(ty.clone());
                        }
                    }
                    SyntaxKind::GenerateBlock => lab.extend(ast::name_of(&n)),
                    _ => {}
                }
            }
        }
        Scopes {
            instances,
            labels,
            values,
            outside,
        }
    }

    /// Whether a module calls a function or task `name` that is declared
    /// neither in it nor outside of modules.
    fn calls_above(&self, d: &Definition, name: &str) -> bool {
        let own = self.values.get(&d.name).is_some_and(|v| v.contains(name));
        let called = |n: &SyntaxNode| {
            n.kind() == SyntaxKind::NameExpr
                && ast::segments(n).eq([name])
                && n.parent().is_some_and(|p| {
                    matches!(p.kind(), SyntaxKind::CallExpr | SyntaxKind::ExprStmt)
                        && p.first_child().as_ref() == Some(n)
                })
        };
        !own && !self.outside.contains(name) && d.node.descendants().any(|n| called(&n))
    }

    /// Whether `path`, written in module `from`, names the own scope of
    /// module `target`: its last step is an instance of `target`, or the
    /// path is `target`'s name.
    fn leads_to(&self, c: &Opened, from: &str, path: &[String], target: &str) -> Lead {
        let (root, path) = match path.split_first() {
            Some((f, rest)) if f == "$root" => (true, rest),
            _ => (false, path),
        };
        let mut cur: Vec<&str> = vec![from];
        let mut into_module = false;
        for (i, s) in path.iter().enumerate() {
            let has = |m: &HashMap<String, HashSet<String>>| {
                cur.iter().any(|d| m.get(*d).is_some_and(|l| l.contains(s)))
            };
            let next: Vec<&str> = cur
                .iter()
                .filter_map(|m| self.instances.get(*m)?.get(s))
                .flatten()
                .map(String::as_str)
                .collect();
            let local = i > 0 || !root;
            if local && !next.is_empty() {
                cur = next;
                into_module = true;
            } else if local && has(&self.labels) {
                into_module = false;
            } else if i > 0 || (local && (has(&self.values) || self.outside.contains(s))) {
                return Lead::Other;
            } else if find_module(c, s).is_ok() {
                cur = vec![s];
                into_module = true;
            } else {
                return Lead::Unknown;
            }
        }
        if !into_module || cur.iter().all(|m| *m != target) {
            Lead::Other
        } else if cur.iter().all(|m| *m == target) {
            Lead::Target
        } else {
            Lead::Unknown
        }
    }
}

/// The interface of a declaration of interface ports; `None` for a generic
/// one and for any other declaration.
fn interface_type(c: &Opened, decl: &SyntaxNode) -> Option<String> {
    match ast::child(decl, SyntaxKind::InterfacePortType) {
        Some(t) if ast::has_token(&t, SyntaxKind::KwInterface) => None,
        Some(t) => first_ident(&t),
        None => ast::child(decl, SyntaxKind::DataType)
            .and_then(|t| ast::child(&t, SyntaxKind::TypeName))
            .and_then(|t| ast::path_segments(&t).pop())
            .filter(|t| {
                let d = c.library.find(t);
                d.is_some_and(|d| d.kind == DefKind::Interface)
            }),
    }
}

/// Segments of an expression naming a scope, `a.b[1].c` as `a`, `b`, `c`;
/// selects are instance or generate array indices.
fn segments(e: &SyntaxNode) -> Option<Vec<String>> {
    match e.kind() {
        SyntaxKind::NameExpr if ast::child(e, SyntaxKind::ScopedName).is_none() => {
            Some(vec![ast::ident_text(&ident_token(e)?)])
        }
        SyntaxKind::MemberExpr => {
            let mut v = segments(&e.first_child()?)?;
            v.push(ast::name_of(e)?);
            Some(v)
        }
        SyntaxKind::SelectExpr => segments(&e.first_child()?),
        SyntaxKind::SystemCallExpr if ast::text(e) == "$root" => Some(vec!["$root".into()]),
        _ => None,
    }
}

fn in_with_clause(n: &SyntaxNode) -> bool {
    n.ancestors().any(|a| a.kind() == SyntaxKind::WithClause)
}

fn unknown_path(path: &SyntaxNode) -> RewriteError {
    RewriteError::Unsupported(format!(
        "renaming with the hierarchical name '{}'",
        ast::text(path)
    ))
}

/// The text of an identifier before a parenthesis: only white space ends an
/// escaped one (LRM 5.6.1).
fn spaced(tok: &SyntaxToken) -> String {
    match tok.kind() {
        SyntaxKind::EscapedIdent => format!("{} ", tok.text()),
        _ => tok.text().to_string(),
    }
}

fn already_declared(module: &str, name: &str) -> RewriteError {
    RewriteError::AlreadyDeclared {
        module: module.into(),
        name: name.into(),
    }
}

/// Whether any structure of the design has a member called `name`.
fn is_member(c: &Opened, name: &str) -> bool {
    c.library
        .units
        .iter()
        .flat_map(|u| u.root.descendants())
        .filter(|n| n.kind() == SyntaxKind::StructMember)
        .any(|m| {
            ast::children(&m, SyntaxKind::Declarator)
                .any(|d| ast::name_of(&d).as_deref() == Some(name))
        })
}

fn is_constant(m: &SyntaxNode, name: &str) -> bool {
    m.descendants().any(|n| {
        matches!(
            n.kind(),
            SyntaxKind::ParamAssign | SyntaxKind::TypedefDecl | SyntaxKind::Enumerator
        ) && ast::name_of(&n).as_deref() == Some(name)
    })
}

fn is_ident(t: &SyntaxToken) -> bool {
    matches!(t.kind(), SyntaxKind::Ident | SyntaxKind::EscapedIdent)
}

fn unsupported(what: &str) -> RewriteError {
    RewriteError::Unsupported(what.into())
}

fn find_module<'c>(c: &'c Opened, name: &str) -> Result<&'c Definition, RewriteError> {
    match c.library.find(name) {
        Some(d) if matches!(d.kind, DefKind::Module | DefKind::Interface) => Ok(d),
        _ => Err(RewriteError::UnknownModule(name.into())),
    }
}

fn check_name(name: &str) -> Result<(), RewriteError> {
    let mut chars = name.chars();
    let ok = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
        && SyntaxKind::keyword(name, KeywordVersion::default()).is_none();
    if ok {
        Ok(())
    } else {
        Err(RewriteError::InvalidName(name.into()))
    }
}

/// Whether `text` parses without syntax errors on its own.
fn parses(text: &str) -> bool {
    parsed(text.to_string(), KeywordVersion::default()).is_some()
}

/// The syntax tree of `text`, unless it has errors.
fn parsed(text: String, keywords: KeywordVersion) -> Option<(FileId, Preprocessed, Parse)> {
    let mut db = SourceDb::new();
    let file = db.add("rewrite.sv", text);
    let mut options = Options::default();
    options.keyword_version = keywords;
    let pp = verilox_syntax::preprocess(&mut db, file, &options);
    let parse = verilox_syntax::parse(&db, &pp, &ParseOptions::default());
    let errors = [&pp.diagnostics, &parse.diagnostics].map(|d| verilox_diag::has_errors(d));
    (errors == [false, false]).then_some((file, pp, parse))
}

fn is_scope(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::GenerateBlock
            | SyntaxKind::SeqBlock
            | SyntaxKind::ParBlock
            | SyntaxKind::FunctionDecl
            | SyntaxKind::TaskDecl
            | SyntaxKind::ForStmt
            | SyntaxKind::ForeachStmt
            | SyntaxKind::LoopGenerate
    )
}

fn is_definition(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::ModuleDecl | SyntaxKind::InterfaceDecl)
}

/// Names declared directly in `scope`; a nested scope adds only its label.
/// The block of a loop generate is labelled in the scope around the loop.
fn declared(scope: &SyntaxNode) -> Vec<String> {
    let mut out = Vec::new();
    let mut open = vec![scope.clone()];
    while let Some(node) = open.pop() {
        for ch in node.children() {
            if is_scope(ch.kind()) {
                if ch.kind() == SyntaxKind::LoopGenerate {
                    out.extend(
                        ast::child(&ch, SyntaxKind::GenerateBlock).and_then(|b| ast::name_of(&b)),
                    );
                } else if !(node == *scope && scope.kind() == SyntaxKind::LoopGenerate) {
                    out.extend(ast::name_of(&ch));
                }
            } else if ch.kind() == SyntaxKind::Name {
                if node != *scope && declares(&node) {
                    out.extend(ast::name_text(&ch));
                }
            } else if ch.kind() != SyntaxKind::StructType {
                open.push(ch);
            }
        }
    }
    out
}

fn declares(parent: &SyntaxNode) -> bool {
    match parent.kind() {
        SyntaxKind::Declarator
        | SyntaxKind::ParamAssign
        | SyntaxKind::TypedefDecl
        | SyntaxKind::Enumerator
        | SyntaxKind::HierInstance
        | SyntaxKind::GenvarDecl
        | SyntaxKind::TfPort
        | SyntaxKind::AnsiPort
        | SyntaxKind::GateInstance
        | SyntaxKind::ModportItem
        | SyntaxKind::ForInit
        | SyntaxKind::ForeachVars => true,
        SyntaxKind::GenvarInit => ast::has_token(parent, SyntaxKind::KwGenvar),
        _ => false,
    }
}

fn is_port(m: &SyntaxNode, name: &str) -> bool {
    let own = ast::child(m, SyntaxKind::NonAnsiPortList).is_none_or(|l| {
        ast::children(&l, SyntaxKind::NonAnsiPort)
            .any(|p| !ast::has_token(&p, SyntaxKind::Dot) && port_name(&p).as_deref() == Some(name))
    });
    own && port_names(m).iter().any(|n| n == name)
}

fn port_names(m: &SyntaxNode) -> Vec<String> {
    let ansi = ast::child(m, SyntaxKind::PortList)
        .into_iter()
        .flat_map(|l| ast::children(&l, SyntaxKind::AnsiPort).collect::<Vec<_>>())
        .filter_map(|p| ast::name_of(&p));
    let non_ansi = ast::child(m, SyntaxKind::NonAnsiPortList)
        .into_iter()
        .flat_map(|l| ast::children(&l, SyntaxKind::NonAnsiPort).collect::<Vec<_>>())
        .filter_map(|p| port_name(&p));
    ansi.chain(non_ansi).collect()
}

/// The name of a non-ANSI port: `x` for `x` and `.x(a)`; a concatenation
/// has none (LRM 23.2.2.1).
fn port_name(p: &SyntaxNode) -> Option<String> {
    ast::name_of(p).or_else(|| {
        let e = p
            .first_child()
            .filter(|e| e.kind() != SyntaxKind::ConcatExpr)?;
        first_ident(&e)
    })
}

fn is_param(m: &SyntaxNode, name: &str) -> bool {
    let header = ast::child(m, SyntaxKind::ParamPortList)
        .into_iter()
        .flat_map(|l| ast::children(&l, SyntaxKind::ParamDecl).collect::<Vec<_>>());
    let body = ast::children(m, SyntaxKind::ParamDecl)
        .filter(|d| ast::has_token(d, SyntaxKind::KwParameter));
    header
        .chain(body)
        .flat_map(|d| ast::children(&d, SyntaxKind::ParamAssign).collect::<Vec<_>>())
        .any(|a| ast::name_of(&a).as_deref() == Some(name))
}

/// Every instantiation of `module`, with the definition that contains it.
fn instances_of<'c>(c: &'c Opened, module: &str) -> Vec<(&'c Definition, SyntaxNode)> {
    let mut out = Vec::new();
    for d in &c.library.definitions {
        for inst in d
            .node
            .descendants()
            .filter(|n| n.kind() == SyntaxKind::Instantiation)
        {
            let ty = ast::child(&inst, SyntaxKind::TypeName).map(|t| ast::path_segments(&t));
            if ty.as_deref() == Some(&[module.to_string()][..]) {
                out.push((d, inst));
            }
        }
    }
    out
}

/// A named connection without parentheses, `.name`.
fn is_implicit(arg: &SyntaxNode) -> bool {
    !ast::has_token(arg, SyntaxKind::LParen)
}

fn in_instance(arg: &SyntaxNode) -> bool {
    arg.parent()
        .and_then(|l| l.parent())
        .is_some_and(|p| p.kind() == SyntaxKind::HierInstance)
}

fn ident_token(node: &SyntaxNode) -> Option<SyntaxToken> {
    ast::tokens(node).find(|t| matches!(t.kind(), SyntaxKind::Ident | SyntaxKind::EscapedIdent))
}

fn label_token(name: &SyntaxNode) -> Result<SyntaxToken, RewriteError> {
    ident_token(name).ok_or_else(|| unsupported("a name without an identifier"))
}

fn first_ident(node: &SyntaxNode) -> Option<String> {
    node.descendants_with_tokens()
        .filter_map(|e| e.into_token())
        .find(|t| matches!(t.kind(), SyntaxKind::Ident | SyntaxKind::EscapedIdent))
        .map(|t| ast::ident_text(&t))
}

fn header_semicolon(m: &SyntaxNode) -> Option<SyntaxToken> {
    ast::token(m, SyntaxKind::Semi)
}

fn first_significant(node: &SyntaxNode) -> Option<SyntaxToken> {
    node.descendants_with_tokens()
        .filter_map(|e| e.into_token())
        .find(|t| !t.kind().is_trivia())
}

fn last_significant(node: &SyntaxNode) -> Option<SyntaxToken> {
    node.descendants_with_tokens()
        .filter_map(|e| e.into_token())
        .filter(|t| !t.kind().is_trivia())
        .last()
}

/// Where a node starts in a source file, when its first token is source
/// text.
fn source_start(c: &Opened, node: &SyntaxNode) -> Option<Span> {
    let tok = first_significant(node)?;
    if c.library.token_expansion(&tok).is_some() {
        return None;
    }
    c.library.token_span(&tok)
}

/// Span of a token whose text can be replaced: source text, or a macro
/// argument written at the macro's usage.
fn editable(c: &Opened, tok: &SyntaxToken) -> Result<Span, RewriteError> {
    let span = c
        .library
        .token_span(tok)
        .ok_or_else(|| unsupported("text without a source location"))?;
    match c.library.token_expansion(tok) {
        None => Ok(span),
        Some(e)
            if e.use_span.file == span.file
                && e.use_span.start <= span.start
                && span.end <= e.use_span.end =>
        {
            Ok(span)
        }
        Some(e) => Err(RewriteError::InMacro(e.name.clone())),
    }
}

/// Span of a token of plain source text, outside macros and directives.
fn plain(c: &Opened, tok: &SyntaxToken) -> Result<Span, RewriteError> {
    if let Some(e) = c.library.token_expansion(tok) {
        return Err(RewriteError::InMacro(e.name.clone()));
    }
    match tok.kind() {
        SyntaxKind::MacroUseTrivia => {
            let name: String = tok
                .text()
                .trim_start_matches('`')
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '$')
                .collect();
            Err(RewriteError::InMacro(name))
        }
        SyntaxKind::DirectiveTrivia | SyntaxKind::InactiveTrivia => {
            Err(unsupported("an edit across a compiler directive"))
        }
        _ => c
            .library
            .token_span(tok)
            .ok_or_else(|| unsupported("text without a source location")),
    }
}

/// The source text from the start of `first` to the end of `last`, which
/// must be contiguous text of one file.
fn range(c: &Opened, first: &SyntaxToken, last: &SyntaxToken) -> Result<Edit, RewriteError> {
    let mut tok = first.clone();
    let span = plain(c, &tok)?;
    let mut end = span.end;
    while tok != *last {
        tok = tok
            .next_token()
            .ok_or_else(|| unsupported("an edit past the end of a file"))?;
        let s = plain(c, &tok)?;
        if s.file != span.file || s.start != end {
            return Err(unsupported("an edit across an included file"));
        }
        end = s.end;
    }
    Ok(Edit {
        file: span.file,
        start: span.start as usize,
        end: end as usize,
        text: String::new(),
    })
}

/// Removes `items[i..=j]` with one separating comma. Items on lines of
/// their own go with those lines, their comments included; comments on
/// other lines stay.
fn remove_items(
    c: &Opened,
    items: &[SyntaxNode],
    i: usize,
    j: usize,
) -> Result<Vec<Edit>, RewriteError> {
    let empty = || unsupported("an empty list item");
    let first = first_significant(&items[i]).ok_or_else(empty)?;
    let last = last_significant(&items[j]).ok_or_else(empty)?;
    let own = range(c, &first, &last)?;
    let src = c.db.file(own.file).text();
    let own_lines = starts_line(src, own.start);
    if let Some(next) = items.get(j + 1) {
        let next_first = first_significant(next).ok_or_else(empty)?;
        let stop = next_first.prev_token().ok_or_else(empty)?;
        let mut e = range(c, &first, &stop)?;
        if own_lines && starts_line(src, e.end) {
            let comma = significant_after(&last).ok_or_else(empty)?;
            let after = plain(c, &comma)?.end as usize;
            e.start = line_start(src, e.start);
            e.end = match line_rest(src, after) {
                Some(rest) => after + rest.len() + 1,
                None => line_start(src, e.end),
            };
        }
        return Ok(vec![e]);
    }
    let Some(prev) = i.checked_sub(1).map(|k| &items[k]) else {
        return Ok(vec![own]);
    };
    let prev_last = last_significant(prev).ok_or_else(empty)?;
    let start = prev_last.next_token().ok_or_else(empty)?;
    let whole = range(c, &start, &last)?;
    let line_end = src[own.end..].find('\n').map(|k| own.end + k);
    let closes_later = significant_after(&last)
        .and_then(|t| c.library.token_span(&t))
        .zip(line_end)
        .is_some_and(|(s, le)| s.file == own.file && s.start as usize > le);
    let comma = significant_after(&prev_last).filter(|t| t.kind() == SyntaxKind::Comma);
    match (own_lines && closes_later, comma, line_end) {
        (true, Some(comma), Some(le)) => {
            let comma = plain(c, &comma)?;
            Ok(vec![
                Edit {
                    file: own.file,
                    start: comma.start as usize,
                    end: comma.end as usize,
                    text: String::new(),
                },
                Edit {
                    file: own.file,
                    start: line_start(src, own.start),
                    end: le + 1,
                    text: String::new(),
                },
            ])
        }
        _ => Ok(vec![whole]),
    }
}

fn significant_after(tok: &SyntaxToken) -> Option<SyntaxToken> {
    let mut t = tok.next_token()?;
    while t.kind().is_trivia() {
        t = t.next_token()?;
    }
    Some(t)
}

/// Removes ANSI ports `i..=j`. The port after them keeps what it inherits
/// (LRM 23.2.2.3): from `input logic a, b` removing `a` leaves `input logic
/// b`, and from `output logic a, reg b` it leaves `output reg b`.
fn remove_ansi_ports(
    c: &Opened,
    ports: &[SyntaxNode],
    i: usize,
    j: usize,
) -> Result<Vec<Edit>, RewriteError> {
    let empty = || unsupported("an empty port");
    let typed = |p: &SyntaxNode| {
        ast::child(p, SyntaxKind::DataType).is_some()
            || ast::child(p, SyntaxKind::InterfacePortType).is_some()
            || ast::tokens(p).any(|t| t.kind().is_keyword())
    };
    let direction = |p: &SyntaxNode| {
        ast::tokens(p).find(|t| {
            matches!(
                t.kind(),
                SyntaxKind::KwInput
                    | SyntaxKind::KwOutput
                    | SyntaxKind::KwInout
                    | SyntaxKind::KwRef
            )
        })
    };
    let whole = remove_items(c, ports, i, j)?;
    let Some(next) = ports.get(j + 1) else {
        return Ok(whole);
    };
    let states = (i..=j).rev().find(|&k| typed(&ports[k]));
    let dir = ports[i..=j].iter().rev().find_map(direction);
    if !typed(next) {
        let Some(k) = states else {
            return Ok(whole);
        };
        // The direction of `input a, logic b, c` is stated apart from the type.
        if direction(&ports[k]).is_none() && dir.is_some() {
            return Err(unsupported(
                "removing a port whose direction and type others inherit",
            ));
        }
        let name = ast::child(&ports[k], SyntaxKind::Name)
            .and_then(|n| ident_token(&n))
            .ok_or_else(|| unsupported("a port without a name"))?;
        let stop = first_significant(next)
            .and_then(|t| t.prev_token())
            .ok_or_else(empty)?;
        let mut edits = vec![range(c, &name, &stop)?];
        if k > i {
            let first = first_significant(&ports[i]).ok_or_else(empty)?;
            let stop = first_significant(&ports[k])
                .and_then(|t| t.prev_token())
                .ok_or_else(empty)?;
            edits.push(range(c, &first, &stop)?);
        }
        return Ok(edits);
    }
    let mut edits = whole;
    let interface = ast::child(next, SyntaxKind::InterfacePortType).is_some()
        || interface_type(c, next).is_some();
    if let (None, Some(dir), false) = (direction(next), dir, interface) {
        let at = plain(c, &first_significant(next).ok_or_else(empty)?)?;
        edits.push(Edit {
            file: at.file,
            start: at.start as usize,
            end: at.start as usize,
            text: format!("{} ", dir.text()),
        });
    }
    Ok(edits)
}

/// Removes a declaration with the rest of its lines when nothing else is
/// on them.
fn remove_lines(c: &Opened, decl: &SyntaxNode) -> Result<Edit, RewriteError> {
    let empty = || unsupported("an empty declaration");
    let first = first_significant(decl).ok_or_else(empty)?;
    let last = last_significant(decl).ok_or_else(empty)?;
    let mut e = range(c, &first, &last)?;
    let src = c.db.file(e.file).text();
    if starts_line(src, e.start) {
        let after = &src[e.end..];
        let rest = after.len() - after.trim_start_matches([' ', '\t']).len();
        if after[rest..].starts_with('\n') || after[rest..].starts_with("\r\n") {
            e.start = line_start(src, e.start);
            e.end += rest
                + if after[rest..].starts_with('\n') {
                    1
                } else {
                    2
                };
        }
    }
    Ok(e)
}

/// The rest of the line after `at` when it is blank or a `//` comment.
fn line_rest(src: &str, at: usize) -> Option<&str> {
    let (rest, _) = src[at..].split_once('\n')?;
    let text = rest.trim_start();
    (text.is_empty() || text.starts_with("//")).then_some(rest)
}

fn line_start(src: &str, at: usize) -> usize {
    src[..at].rfind('\n').map_or(0, |i| i + 1)
}

fn starts_line(src: &str, at: usize) -> bool {
    src[line_start(src, at)..at].trim().is_empty()
}

fn indent_at(src: &str, at: usize) -> &str {
    let line = &src[line_start(src, at)..];
    &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
}

/// A text in place of a file keeps the name it was given.
fn path_of(db: &SourceDb, file: FileId) -> PathBuf {
    let f = db.file(file);
    let path = f.path().filter(|p| db.display_path(p) == f.name());
    path.map_or_else(|| PathBuf::from(f.name()), |p| p.to_path_buf())
}
