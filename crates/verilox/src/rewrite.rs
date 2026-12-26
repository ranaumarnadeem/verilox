// SPDX-License-Identifier: Apache-2.0
//! Edits to the source files of a compiled design that keep all text they
//! do not change, formatting and comments included.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::path::PathBuf;

use verilox_elab::Direction;
use verilox_hir::internal as ast;
use verilox_hir::{DefKind, Definition, Library};
use verilox_span::internal::on_large_stack;
use verilox_span::{FileId, SourceDb, Span};
use verilox_syntax::{KeywordVersion, Options, ParseOptions, SyntaxKind, SyntaxNode, SyntaxToken};

use crate::Compiled;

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
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Edit {
    file: FileId,
    start: usize,
    end: usize,
    text: String,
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
        let edits = on_large_stack(|| renamed(&Opened::new(c), module, old, new))?;
        self.edits.extend(edits);
        Ok(())
    }

    /// Adds a port to the header of `module` in the header's style: an
    /// ANSI entry, or a list entry plus a declaration after the last port
    /// declaration. `ty` is the data type text, such as `logic [7:0]`, or
    /// empty. Instances of the module are not changed.
    pub fn add_port(
        &mut self,
        c: &Compiled,
        module: &str,
        direction: Direction,
        ty: &str,
        name: &str,
    ) -> Result<(), RewriteError> {
        let c = &Opened::new(c);
        let def = find_module(c, module)?;
        check_name(name)?;
        let dir = match direction {
            Direction::In => "input",
            Direction::Out => "output",
            Direction::InOut => "inout",
            Direction::Ref => "ref",
            Direction::Interface => return Err(unsupported("adding an interface port")),
        };
        let pending = self
            .ports
            .iter()
            .any(|p| p.module == module && p.name == name);
        if pending || declared(&def.node).iter().any(|n| n == name) {
            return Err(RewriteError::AlreadyDeclared {
                module: module.into(),
                name: name.into(),
            });
        }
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
        let m = &def.node;
        let mut edits = Vec::new();
        let ansi: Vec<SyntaxNode> = ast::child(m, SyntaxKind::PortList)
            .map(|l| ast::children(&l, SyntaxKind::AnsiPort).collect())
            .unwrap_or_default();
        let non_ansi: Vec<SyntaxNode> = ast::child(m, SyntaxKind::NonAnsiPortList)
            .map(|l| ast::children(&l, SyntaxKind::NonAnsiPort).collect())
            .unwrap_or_default();
        if let Some(i) = ansi
            .iter()
            .position(|p| ast::name_of(p).as_deref() == Some(name))
        {
            edits.extend(remove_ansi_port(c, &ansi, i)?);
        } else if let Some(i) = non_ansi
            .iter()
            .position(|p| first_ident(p).as_deref() == Some(name))
        {
            edits.extend(remove_item(c, &non_ansi, i)?);
            for decl in m.children().filter(|n| {
                matches!(
                    n.kind(),
                    SyntaxKind::PortDecl | SyntaxKind::NetDecl | SyntaxKind::DataDecl
                )
            }) {
                let items: Vec<SyntaxNode> = ast::children(&decl, SyntaxKind::Declarator).collect();
                let Some(k) = items
                    .iter()
                    .position(|d| ast::name_of(d).as_deref() == Some(name))
                else {
                    continue;
                };
                if items.len() == 1 {
                    edits.push(remove_lines(c, &decl)?);
                } else {
                    edits.extend(remove_item(c, &items, k)?);
                }
            }
        } else {
            return Err(RewriteError::NotAPort {
                module: module.into(),
                name: name.into(),
            });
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
                if let Some(k) = items.iter().position(|a| {
                    a.kind() == SyntaxKind::NamedArg && ast::name_of(a).as_deref() == Some(name)
                }) {
                    edits.extend(remove_item(c, &items, k)?);
                }
            }
        }
        self.edits.extend(edits);
        self.removed.push((module.into(), name.into()));
        Ok(())
    }

    /// Inserts `text`, one or more module items, before the end keyword of
    /// `module`, each line indented like the module's last item.
    pub fn insert(&mut self, c: &Compiled, module: &str, text: &str) -> Result<(), RewriteError> {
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
    /// first line.
    pub fn finish(mut self, c: &Compiled) -> Result<Vec<(PathBuf, String)>, RewriteError> {
        let c = &Opened::new(c);
        let ports = std::mem::take(&mut self.ports);
        let mut modules: Vec<&str> = Vec::new();
        for p in &ports {
            if !modules.contains(&p.module.as_str()) {
                modules.push(&p.module);
            }
        }
        for m in modules {
            let new: Vec<&NewPort> = ports.iter().filter(|p| p.module == m).collect();
            self.port_edits(c, m, &new)?;
        }
        let mut by_file: BTreeMap<usize, Vec<Edit>> = BTreeMap::new();
        for e in self.edits {
            by_file.entry(e.file.index()).or_default().push(e);
        }
        let mut out = Vec::new();
        for mut edits in by_file.into_values() {
            let file = edits[0].file;
            let path = path_of(c.db, file);
            edits.sort_by_key(|e| (e.start, e.end));
            edits.dedup();
            if edits.windows(2).any(|w| w[1].start < w[0].end) {
                return Err(RewriteError::Overlap(path));
            }
            let src = c.db.file(file).text();
            let crlf = src.find('\n').is_some_and(|i| src[..i].ends_with('\r'));
            let mut text = String::with_capacity(src.len());
            let mut pos = 0;
            for e in &edits {
                text.push_str(&src[pos..e.start]);
                let added = e.text.replace("\r\n", "\n");
                text.push_str(&if crlf {
                    added.replace('\n', "\r\n")
                } else {
                    added
                });
                pos = e.end;
            }
            text.push_str(&src[pos..]);
            out.push((path, text));
        }
        Ok(out)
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
            let at = src[end..].find('\n').map_or(end, |i| {
                end + src[end..end + i].trim_end_matches('\r').len()
            });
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
        let multiline =
            first.file == file && src[lp.end as usize..first.start as usize].contains('\n');
        if !multiline {
            let text: String = texts.iter().map(|t| format!(", {t}")).collect();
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
        match src[end..].find('\n').map(|i| end + i) {
            Some(nl) if nl < close => {
                self.edits.push(Edit {
                    file,
                    start: end,
                    end,
                    text: ",".into(),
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
                let text: String = texts.iter().map(|t| format!(",\n{indent}{t}")).collect();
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
        return Err(RewriteError::AlreadyDeclared {
            module: module.into(),
            name: new.into(),
        });
    }
    let mut r = Renamer {
        c,
        module,
        old,
        new,
        edits: Vec::new(),
    };
    r.walk(&def.node, false)?;
    let port = is_port(&def.node, old);
    let param = is_param(&def.node, old);
    if port || param {
        r.instances(module, port, param)?;
    }
    r.hierarchical()?;
    Ok(r.edits)
}

struct Renamer<'a> {
    c: &'a Opened<'a>,
    module: &'a str,
    old: &'a str,
    new: &'a str,
    edits: Vec<Edit>,
}

impl Renamer<'_> {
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
                SyntaxKind::VerifSkip => self.verif(&ch, clash)?,
                _ => self.walk(&ch, clash)?,
            }
        }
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
            Some(SyntaxKind::MemberExpr) => Ok(()),
            Some(SyntaxKind::NamedArg) => {
                let arg = parent
                    .as_ref()
                    .ok_or_else(|| unsupported("a detached name"))?;
                if is_implicit(arg) && in_instance(arg) {
                    self.check_clash(clash)?;
                    let tok = label_token(name)?;
                    let text = format!("{}({})", tok.text(), self.new);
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
            || is_pattern_key(node)
        {
            return Ok(());
        }
        let Some(tok) = ident_token(node) else {
            return self.walk(node, clash);
        };
        let text = ast::ident_text(&tok);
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
        for d in &c.library.definitions {
            if !matches!(d.kind, DefKind::Module | DefKind::Interface) {
                continue;
            }
            for m in d
                .node
                .descendants()
                .filter(|n| n.kind() == SyntaxKind::MemberExpr)
            {
                let Some(name) = ast::child(&m, SyntaxKind::Name) else {
                    continue;
                };
                if ast::name_text(&name).as_deref() != Some(self.old) {
                    continue;
                }
                let path = m.first_child().and_then(|b| segments(&b));
                if path.is_some_and(|p| scopes.leads_to(c, &d.name, &p, self.module)) {
                    self.replace(&label_token(&name)?, self.new.to_string())?;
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
                    if !path.is_empty() && scopes.leads_to(c, &d.name, &path, self.module) {
                        self.replace(&toks[k], self.new.to_string())?;
                    }
                }
            }
        }
        Ok(())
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
            format!("{}({})", self.new, tok.text())
        } else {
            self.new.to_string()
        };
        self.replace(&tok, text)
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
        let span = editable(self.c, tok)?;
        self.edits.push(Edit {
            file: span.file,
            start: span.start as usize,
            end: span.end as usize,
            text,
        });
        Ok(())
    }
}

/// Instances and generate block labels of every module, for following
/// hierarchical paths.
struct Scopes {
    instances: HashMap<String, HashMap<String, String>>,
    labels: HashMap<String, HashSet<String>>,
}

impl Scopes {
    fn new(c: &Opened) -> Scopes {
        let mut instances: HashMap<String, HashMap<String, String>> = HashMap::new();
        let mut labels: HashMap<String, HashSet<String>> = HashMap::new();
        for d in &c.library.definitions {
            let inst = instances.entry(d.name.clone()).or_default();
            let lab = labels.entry(d.name.clone()).or_default();
            for n in d.node.descendants() {
                match n.kind() {
                    SyntaxKind::Instantiation => {
                        let ty =
                            ast::child(&n, SyntaxKind::TypeName).map(|t| ast::path_segments(&t));
                        let Some([ty]) = ty.as_deref() else {
                            continue;
                        };
                        for hi in ast::children(&n, SyntaxKind::HierInstance) {
                            inst.extend(ast::name_of(&hi).map(|name| (name, ty.clone())));
                        }
                    }
                    SyntaxKind::AnsiPort => {
                        let ty = ast::child(&n, SyntaxKind::InterfacePortType)
                            .and_then(|t| first_ident(&t));
                        if let (Some(ty), Some(name)) = (ty, ast::name_of(&n)) {
                            inst.insert(name, ty);
                        }
                    }
                    SyntaxKind::GenerateBlock => lab.extend(ast::name_of(&n)),
                    _ => {}
                }
            }
        }
        Scopes { instances, labels }
    }

    /// Whether `path`, written in module `from`, names the own scope of
    /// module `target`: its last step is an instance of `target`, or the
    /// path is `target`'s name.
    fn leads_to(&self, c: &Opened, from: &str, path: &[String], target: &str) -> bool {
        let mut cur = from.to_string();
        let mut into_module = false;
        for (i, s) in path.iter().enumerate() {
            if let Some(ty) = self.instances.get(&cur).and_then(|m| m.get(s)) {
                cur = ty.clone();
                into_module = true;
            } else if i == 0 && find_module(c, s).is_ok() {
                cur = s.clone();
                into_module = true;
            } else if self.labels.get(&cur).is_some_and(|l| l.contains(s)) {
                into_module = false;
            } else {
                return false;
            }
        }
        into_module && cur == target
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
        _ => None,
    }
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
    let mut db = SourceDb::new();
    let file = db.add("rewrite.sv", text);
    let pp = verilox_syntax::preprocess(&mut db, file, &Options::default());
    let tree = verilox_syntax::parse(&db, &pp, &ParseOptions::default());
    !verilox_diag::has_errors(&tree.diagnostics) && !verilox_diag::has_errors(&pp.diagnostics)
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
        | SyntaxKind::ForeachVars => true,
        SyntaxKind::GenvarInit => ast::has_token(parent, SyntaxKind::KwGenvar),
        SyntaxKind::ForInit => ast::child(parent, SyntaxKind::DataType).is_some(),
        _ => false,
    }
}

fn is_port(m: &SyntaxNode, name: &str) -> bool {
    let ansi = ast::child(m, SyntaxKind::PortList).is_some_and(|l| {
        ast::children(&l, SyntaxKind::AnsiPort).any(|p| ast::name_of(&p).as_deref() == Some(name))
    });
    let non_ansi = ast::child(m, SyntaxKind::NonAnsiPortList).is_some_and(|l| {
        ast::children(&l, SyntaxKind::NonAnsiPort).any(|p| first_ident(&p).as_deref() == Some(name))
    });
    ansi || non_ansi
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

/// The key of a `key: value` assignment pattern item.
fn is_pattern_key(node: &SyntaxNode) -> bool {
    node.parent().is_some_and(|p| {
        p.kind() == SyntaxKind::PatternItem
            && ast::has_token(&p, SyntaxKind::Colon)
            && p.first_child().as_ref() == Some(node)
    })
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

/// Removes `items[i]` with one separating comma. An item on lines of its
/// own goes with those lines, its comment included; comments on other
/// lines stay.
fn remove_item(c: &Opened, items: &[SyntaxNode], i: usize) -> Result<Vec<Edit>, RewriteError> {
    let empty = || unsupported("an empty list item");
    let item = &items[i];
    let first = first_significant(item).ok_or_else(empty)?;
    let last = last_significant(item).ok_or_else(empty)?;
    let own = range(c, &first, &last)?;
    let src = c.db.file(own.file).text();
    let own_lines = starts_line(src, own.start);
    if let Some(next) = items.get(i + 1) {
        let next_first = first_significant(next).ok_or_else(empty)?;
        let stop = next_first.prev_token().ok_or_else(empty)?;
        let mut e = range(c, &first, &stop)?;
        if own_lines && starts_line(src, e.end) {
            e.start = line_start(src, e.start);
            e.end = line_start(src, e.end);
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

/// Removes an ANSI port. A following port that inherits its direction and
/// type keeps them: from `input logic a, b` removing `a` leaves `input
/// logic b`.
fn remove_ansi_port(c: &Opened, ports: &[SyntaxNode], i: usize) -> Result<Vec<Edit>, RewriteError> {
    let port = &ports[i];
    let explicit = |p: &SyntaxNode| {
        ast::child(p, SyntaxKind::DataType).is_some()
            || ast::tokens(p).any(|t| t.kind().is_keyword())
    };
    match ports.get(i + 1) {
        Some(next) if explicit(port) && !explicit(next) => {
            let name = ast::child(port, SyntaxKind::Name)
                .and_then(|n| ident_token(&n))
                .ok_or_else(|| unsupported("a port without a name"))?;
            let stop = first_significant(next)
                .and_then(|t| t.prev_token())
                .ok_or_else(|| unsupported("an empty port"))?;
            Ok(vec![range(c, &name, &stop)?])
        }
        _ => remove_item(c, ports, i),
    }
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

fn path_of(db: &SourceDb, file: FileId) -> PathBuf {
    let f = db.file(file);
    f.path()
        .map_or_else(|| PathBuf::from(f.name()), |p| p.to_path_buf())
}
