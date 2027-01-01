// SPDX-License-Identifier: Apache-2.0
//! What packages offer: imports and exports.

use std::collections::{HashMap, HashSet};

use verilox_diag::Code;
use verilox_hir::internal as ast;
use verilox_span::Span;
use verilox_syntax::{SyntaxKind, SyntaxNode};

use super::{Elab, ScopeNames};
use crate::scope::{Env, FrameId, Sym};

/// The export declarations of a package (LRM 26.6).
#[derive(Default)]
pub(super) struct Exports {
    names: HashSet<String>,
    /// The packages of which `*` exports what is imported; `None` for all.
    all_of: Vec<Option<String>>,
    /// The names that the package refers to: `*` exports no others.
    used: HashSet<String>,
}

/// The scope that declares what each package offers under one name.
#[derive(Default)]
pub(super) struct Offers {
    known: HashMap<FrameId, Option<FrameId>>,
    /// Depends on a package that is still being read.
    early: bool,
}

/// The package and the name of an import or export item, without what `*`
/// stands for.
pub fn item_names(item: &SyntaxNode) -> (Option<String>, Option<String>) {
    let star_first = ast::first_token(item).is_some_and(|t| t.kind() == SyntaxKind::Star);
    let mut names = ast::children(item, SyntaxKind::Name).filter_map(|n| ast::name_text(&n));
    let package = if star_first { None } else { names.next() };
    (package, names.next())
}

fn names_used(package: &SyntaxNode) -> HashSet<String> {
    let mut out = HashSet::new();
    for item in package.children() {
        let of = |k: SyntaxKind| item.descendants().filter(move |n| n.kind() == k);
        let references = of(SyntaxKind::NameExpr).chain(of(SyntaxKind::TypeName));
        let mut used: HashSet<String> = references
            .filter_map(|n| match ast::path_segments(&n).as_mut_slice() {
                [name] => Some(std::mem::take(name)),
                _ => None,
            })
            .collect();
        if matches!(
            item.kind(),
            SyntaxKind::FunctionDecl | SyntaxKind::TaskDecl | SyntaxKind::LetDecl
        ) {
            for own in of(SyntaxKind::Name).filter_map(|n| ast::name_text(&n)) {
                used.remove(&own);
            }
        }
        out.extend(used);
        if item.kind() == SyntaxKind::ImportDecl {
            out.extend(item.children().filter_map(|i| item_names(&i).1));
        }
    }
    out
}

/// Whether a package imports `name` from `from`, by its name or with all.
fn imports(package: &SyntaxNode, from: &str, name: &str) -> bool {
    let decls = package
        .descendants()
        .filter(|n| n.kind() == SyntaxKind::ImportDecl);
    let mut items = decls.flat_map(|n| n.children()).map(|i| item_names(&i));
    items.any(|(p, n)| p.as_deref() == Some(from) && n.is_none_or(|n| n == name))
}

impl Elab<'_> {
    /// `declared` are the other names of the scope.
    pub(super) fn import(&mut self, env: &Env, node: &SyntaxNode, declared: &ScopeNames) {
        let Some(&frame) = env.frames.last() else {
            return;
        };
        for item in ast::children(node, SyntaxKind::ImportItem) {
            let (Some(package), name) = item_names(&item) else {
                continue;
            };
            let Some(from) = self.package_of(&item, &package) else {
                continue;
            };
            match name {
                Some(name) if declared.contains(&name) => {
                    let message =
                        format!("'{name}' is imported from '{package}' and declared in one scope");
                    self.diag(Code::Redeclared, self.lib.span(&item), message);
                }
                Some(name) => self.import_name(env, &item, from, &package, name),
                None if self.frames[frame].wildcard.contains(&package) => {}
                None => self.frames[frame].wildcard.push(package),
            }
        }
    }

    /// An import in a block or a function.
    pub(crate) fn local_import(&mut self, env: &mut Env, node: &SyntaxNode) {
        for item in ast::children(node, SyntaxKind::ImportItem) {
            let (Some(package), name) = item_names(&item) else {
                continue;
            };
            if self.package_of(&item, &package).is_none() {
                continue;
            }
            let Some(name) = name else {
                if let Some(f) = env.locals.last_mut() {
                    f.wildcard.push(package);
                }
                continue;
            };
            match (self.package_sym(&package, &name), env.locals.last_mut()) {
                (Some(sym), Some(f)) => _ = f.names.insert(name, sym),
                _ => self.not_in_package(&item, &package, &name),
            }
        }
    }

    fn import_name(
        &mut self,
        env: &Env,
        item: &SyntaxNode,
        from: FrameId,
        package: &str,
        name: String,
    ) {
        let (Some(&frame), Some(source)) = (env.frames.last(), self.offered(from, &name)) else {
            self.not_in_package(item, package, &name);
            return;
        };
        let before = self.imported_name(frame, &name);
        if before.is_some_and(|f| f != source) {
            let message = format!("'{name}' is imported from '{package}' and another package");
            self.diag(Code::Redeclared, self.lib.span(item), message);
            return;
        }
        if let Some(sym) = self.frames[source].names.get(&name).cloned() {
            self.define(env, name.clone(), sym);
            self.frames[frame].imported.push((name, source));
        }
    }

    pub(super) fn export(&mut self, env: &Env, node: &SyntaxNode) {
        let (Some(&frame), Some(parent)) = (env.frames.last(), node.parent()) else {
            return;
        };
        self.exports.entry(frame).or_insert_with(|| Exports {
            used: names_used(&parent),
            ..Exports::default()
        });
        for item in ast::children(node, SyntaxKind::ImportItem) {
            let (package, name) = item_names(&item);
            let from = match &package {
                Some(package) => match self.package_of(&item, package) {
                    Some(from) => Some(from),
                    None => continue,
                },
                None => None,
            };
            if let (Some(package), Some(from), Some(name)) = (&package, from, &name) {
                // LRM 26.6: the export imports a name that no other use has.
                let own = self.declares(frame, name);
                if own || !imports(&parent, package, name) {
                    let message = format!("exported name '{package}::{name}' is not imported");
                    self.diag(Code::Undeclared, self.lib.span(&item), message);
                    continue;
                }
                self.import_name(env, &item, from, package, name.clone());
            }
            if let Some(exports) = self.exports.get_mut(&frame) {
                match name {
                    Some(name) => _ = exports.names.insert(name),
                    None => exports.all_of.push(package),
                }
            }
        }
    }

    /// The scope of the package that an import or export item names.
    fn package_of(&mut self, item: &SyntaxNode, package: &str) -> Option<FrameId> {
        let found = self.package_frame(package);
        if found.is_none() {
            let message = format!("undeclared package '{package}'");
            self.diag(Code::Undeclared, self.lib.span(item), message);
        }
        found
    }

    fn not_in_package(&mut self, item: &SyntaxNode, package: &str, name: &str) {
        if self.is_opaque(name) {
            return;
        }
        let message = format!("undeclared identifier '{package}::{name}'");
        self.diag(Code::Undeclared, self.lib.span(item), message);
    }

    /// What `pkg::name` names.
    pub fn package_sym(&mut self, pkg: &str, name: &str) -> Option<Sym> {
        let frame = self.package_frame(pkg)?;
        let declared = self.offered(frame, name)?;
        self.frames[declared].names.get(name).cloned()
    }

    /// The scope that declares what the package of `frame` offers as `name`:
    /// its own, or that of a package it exports the name from. A name that it
    /// only imports is not part of it (LRM 26.3).
    fn offered(&mut self, frame: FrameId, name: &str) -> Option<FrameId> {
        if self.declares(frame, name) {
            return Some(frame);
        }
        self.exports.get(&frame)?;
        let mut offers = self.offers.remove(name).unwrap_or_default();
        let found = self.offered_with(frame, name, &mut offers);
        if !offers.early {
            self.offers.insert(name.to_string(), offers);
        }
        found
    }

    fn offered_with(&mut self, frame: FrameId, name: &str, offers: &mut Offers) -> Option<FrameId> {
        offers.early |= self.unread.contains(&frame);
        if self.declares(frame, name) {
            return Some(frame);
        }
        let exports = self.exports.get(&frame)?;
        let by_name = exports.names.contains(name);
        if !by_name && !exports.used.contains(name) {
            return None;
        }
        if let Some(found) = offers.known.get(&frame) {
            return *found;
        }
        let all_of = exports.all_of.clone();
        // What packages that import each other find in each other.
        offers.known.insert(frame, None);
        let found = match self.imported_name(frame, name) {
            Some(source) => Some(source),
            None => match self.wildcard_with(frame, name, offers) {
                Some((source, None)) => Some(source),
                _ => None,
            },
        };
        let found = found.filter(|source| {
            by_name
                || all_of.iter().any(|package| match package {
                    Some(package) => {
                        let from = self.package_frame(package);
                        from.and_then(|f| self.offered_with(f, name, offers)) == Some(*source)
                    }
                    None => true,
                })
        });
        offers.known.insert(frame, found);
        found
    }

    /// The scope that declares `name`, if an import of that name brought it to
    /// `frame`.
    fn imported_name(&self, frame: FrameId, name: &str) -> Option<FrameId> {
        let mut imported = self.frames[frame].imported.iter();
        imported.find(|(n, _)| n == name).map(|(_, f)| *f)
    }

    pub(crate) fn declares(&self, frame: FrameId, name: &str) -> bool {
        let frame = &self.frames[frame];
        frame.names.contains_key(name) && !frame.imported.iter().any(|(n, _)| n == name)
    }

    /// The scope that declares `name` for the wildcard imports of `frame`, with
    /// the two imports that offer different declarations of it, if so.
    pub(super) fn wildcard(
        &mut self,
        frame: FrameId,
        name: &str,
    ) -> Option<(FrameId, Option<[usize; 2]>)> {
        self.wildcard_from(frame, |me, package| me.offered(package, name))
    }

    fn wildcard_with(
        &mut self,
        frame: FrameId,
        name: &str,
        offers: &mut Offers,
    ) -> Option<(FrameId, Option<[usize; 2]>)> {
        self.wildcard_from(frame, |me, package| me.offered_with(package, name, offers))
    }

    fn wildcard_from(
        &mut self,
        frame: FrameId,
        mut offered: impl FnMut(&mut Self, FrameId) -> Option<FrameId>,
    ) -> Option<(FrameId, Option<[usize; 2]>)> {
        let mut first: Option<(usize, FrameId)> = None;
        for i in 0..self.frames[frame].wildcard.len() {
            let package = &self.frames[frame].wildcard[i];
            let package = match self.packages.get(package) {
                Some(f) => *f,
                None => {
                    let package = package.clone();
                    self.package_frame(&package)
                }
            };
            let Some(found) = package.and_then(|f| offered(self, f)) else {
                continue;
            };
            match first {
                None => first = Some((i, found)),
                Some((k, f)) if f != found => return Some((f, Some([k, i]))),
                Some(_) => {}
            }
        }
        first.map(|(_, f)| (f, None))
    }

    /// The packages between which `name` is ambiguous in `env` (LRM 26.3).
    pub(crate) fn ambiguous(&mut self, env: &Env, name: &str) -> Option<[String; 2]> {
        if env.locals.iter().any(|f| f.names.contains_key(name)) {
            return None;
        }
        for &frame in env.frames.iter().rev() {
            if self.frames[frame].names.contains_key(name) {
                return None;
            }
            if let Some((_, both)) = self.wildcard(frame, name) {
                return both.map(|both| both.map(|i| self.frames[frame].wildcard[i].clone()));
            }
        }
        None
    }

    /// Whether a block of statements in the module has this name (LRM 9.3.5).
    fn names_block(&self, name: &str) -> bool {
        let id = self.current();
        id.is_some_and(|id| self.has_named_block(id, name))
    }

    /// Reports `name`, a `what` that nothing declares or that two packages
    /// offer.
    pub(crate) fn unresolved(&mut self, env: &Env, name: &str, what: &str, span: Option<Span>) {
        match self.ambiguous(env, name) {
            Some([a, b]) => {
                let message = format!("'{name}' is in both of the packages '{a}' and '{b}'");
                self.diag(Code::AmbiguousImport, span, message);
            }
            // What reads it is reported as not followed.
            None if self.names_block(name) => {}
            None => {
                let message = format!("undeclared {what} '{name}'");
                self.diag(Code::Undeclared, span, message);
            }
        }
    }
}
