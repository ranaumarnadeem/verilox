// SPDX-License-Identifier: Apache-2.0
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};

use verilox_elab::internal::{items, position, Item};
use verilox_elab::{Design, InstanceId, Ty, Value};
use verilox_hir::internal as ast;
use verilox_hir::Library;
use verilox_syntax::{SyntaxKind, SyntaxNode};

use crate::elab_emit::{ident, simple_name, typed_value, value_text, Types};
use crate::printer::Rename;

/// Names an instance gives its objects, relative to the instance.
pub(crate) struct Known<'a> {
    design: &'a Design,
    lib: &'a Library,
    inst: InstanceId,
    /// Signals.
    pub(crate) objects: HashSet<String>,
    pub(crate) children: HashMap<String, InstanceId>,
    /// Types, enum constants, functions, tasks and block labels of generate
    /// blocks.
    pub(crate) declared: HashSet<String>,
    /// Localparams of generate blocks.
    pub(crate) constants: HashMap<String, (Value, Ty)>,
    /// The constants that some reference needs as a name.
    pub(crate) used: RefCell<BTreeSet<String>>,
}

/// Text for `rel` followed by a select or a member.
fn before_postfix(rel: &str) -> String {
    let mut text = ident(rel);
    if text.starts_with('\\') {
        text.push(' ');
    }
    text
}

impl<'a> Known<'a> {
    pub(crate) fn new(design: &'a Design, lib: &'a Library, inst: InstanceId) -> Self {
        Known {
            design,
            lib,
            inst,
            objects: design[inst]
                .signals
                .iter()
                .map(|s| s.name.clone())
                .collect(),
            children: HashMap::new(),
            declared: HashSet::new(),
            constants: HashMap::new(),
            used: RefCell::default(),
        }
    }

    /// The child that the instance `hier` creates in `scope`, the first one
    /// of an array.
    pub(crate) fn child(&self, scope: &str, hier: &SyntaxNode) -> Option<InstanceId> {
        let name = ast::name_of(hier)?;
        let full = match scope {
            "" => name,
            s => format!("{s}.{name}"),
        };
        if let Some(id) = self.children.get(&full) {
            return Some(*id);
        }
        let array = format!("{full}[");
        let elements = self.children.iter().filter(|(k, _)| k.starts_with(&array));
        elements.map(|(_, id)| *id).min_by_key(|id| position(*id))
    }

    /// Whether `inst` creates an instance array named `rel`.
    fn is_array(&self, inst: InstanceId, rel: &str) -> bool {
        let (scope, name) = rel.rsplit_once('.').unwrap_or(("", rel));
        items(&self.design[inst])
            .iter()
            .filter(|i| i.scope == scope)
            .filter_map(|i| i.node(self.lib))
            .flat_map(|n| ast::children(&n, SyntaxKind::HierInstance).collect::<Vec<_>>())
            .any(|h| {
                ast::child(&h, SyntaxKind::UnpackedDim).is_some()
                    && ast::name_of(&h).as_deref() == Some(name)
            })
    }

    /// The child `rel` of `inst` as the output names it.
    fn child_text(&self, inst: InstanceId, rel: &str) -> String {
        let indexes = rel.match_indices('[').map(|(i, _)| i);
        let last_name = rel.rfind('.').unwrap_or(0);
        for i in indexes.filter(|i| *i > last_name) {
            if self.is_array(inst, &rel[..i]) {
                return format!("{}{}", before_postfix(&rel[..i]), &rel[i..]);
            }
        }
        ident(rel)
    }

    fn child_of(&self, inst: InstanceId, rel: &str) -> Option<InstanceId> {
        if inst == self.inst {
            return self.children.get(rel).copied();
        }
        let path = format!("{}.{rel}", self.design[inst].path);
        let mut children = self.design[inst].children.iter().copied();
        children.find(|c| self.design[*c].path == path)
    }

    /// Text for the signal or child instance at the path `rel` below `inst`.
    fn path_text(&self, inst: InstanceId, rel: &str) -> Option<String> {
        let inst = self.design[inst].module.unwrap_or(inst);
        let own = inst == self.inst;
        if own && self.objects.contains(rel) || !own && self.design[inst].signal(rel).is_some() {
            return Some(ident(rel));
        }
        if self.child_of(inst, rel).is_some() {
            return Some(self.child_text(inst, rel));
        }
        rel.match_indices('.').find_map(|(i, _)| {
            let child = self.child_of(inst, &rel[..i])?;
            let below = self.path_text(child, &rel[i + 1..])?;
            let mut head = self.child_text(inst, &rel[..i]);
            if head.starts_with('\\') && !head.ends_with(']') {
                head.push(' ');
            }
            Some(format!("{head}.{below}"))
        })
    }
}

/// `name` in `scope` and in the scopes around it, innermost first.
pub(crate) fn candidates<'a>(scope: &'a str, name: &'a str) -> impl Iterator<Item = String> + 'a {
    let mut next = Some(scope);
    std::iter::from_fn(move || {
        let scope = next?;
        if scope.is_empty() {
            next = None;
            return Some(name.to_string());
        }
        next = Some(scope.rfind('.').map_or("", |i| &scope[..i]));
        Some(format!("{scope}.{name}"))
    })
}

fn is_block(k: SyntaxKind) -> bool {
    matches!(k, SyntaxKind::SeqBlock | SyntaxKind::ParBlock)
}

/// Whether a node is a scope of its own for the names declared in it.
fn opens_scope(n: &SyntaxNode) -> bool {
    use SyntaxKind::*;
    match n.kind() {
        SeqBlock | ParBlock => n
            .children()
            .any(|c| matches!(c.kind(), Name | DataDecl | ParamDecl | TypedefDecl)),
        ForStmt => ast::child(n, ForInit).is_some_and(|i| ast::child(&i, DataType).is_some()),
        ForeachStmt | FunctionDecl | TaskDecl | LetDecl | CaseItem | IfStmt | ConditionalExpr => {
            true
        }
        _ => false,
    }
}

/// Names declared inside an item, with the nodes that limit their scopes.
fn locals(root: &SyntaxNode) -> HashMap<String, Vec<SyntaxNode>> {
    use SyntaxKind::*;
    let mut out: HashMap<String, Vec<SyntaxNode>> = HashMap::new();
    for name in root.descendants().filter(|n| n.kind() == Name) {
        let Some(owner) = name.parent() else {
            continue;
        };
        let declares = match owner.kind() {
            Declarator => owner.parent().is_none_or(|p| p.kind() != StructMember),
            TfPort | ForInit | ForeachVars | LetPort | TypedefDecl | Enumerator | VarPattern
            | ParamAssign | SeqBlock | ParBlock => true,
            _ => false,
        };
        if !declares {
            continue;
        }
        if let (Some(text), Some(scope)) = (ast::name_text(&name), scope_of(&owner, root)) {
            out.entry(text).or_default().push(scope);
        }
    }
    out
}

/// The scope inside `root` that a name declared by `owner` belongs to.
fn scope_of(owner: &SyntaxNode, root: &SyntaxNode) -> Option<SyntaxNode> {
    let skip = usize::from(is_block(owner.kind()));
    let outer = root.parent();
    owner
        .ancestors()
        .skip(skip)
        .take_while(|a| Some(a) != outer.as_ref())
        .find(opens_scope)
}

/// Labels of the blocks in an item that no other scope of the item holds.
pub(crate) fn labels(root: &SyntaxNode) -> impl Iterator<Item = String> + '_ {
    root.descendants()
        .filter(|n| is_block(n.kind()) && scope_of(n, root).is_none())
        .filter_map(|n| ast::name_of(&n))
}

/// Resolves the names of one item to those of the flattened module.
pub(crate) struct ItemNames<'a> {
    known: &'a Known<'a>,
    item: &'a Item,
    root: SyntaxNode,
    locals: HashMap<String, Vec<SyntaxNode>>,
    types: Types<'a>,
    /// Ports of the child that the item's instance connects.
    pub(crate) ports: Vec<String>,
}

impl<'a> ItemNames<'a> {
    pub(crate) fn new(
        known: &'a Known<'a>,
        item: &'a Item,
        root: &SyntaxNode,
        types: &Types<'a>,
    ) -> Self {
        ItemNames {
            known,
            item,
            root: root.clone(),
            locals: locals(root),
            types: types.at(&item.scope),
            ports: Vec::new(),
        }
    }

    fn is_local(&self, name: &str, at: &SyntaxNode) -> bool {
        self.locals
            .get(name)
            .is_some_and(|scopes| at.ancestors().any(|a| scopes.contains(&a)))
    }

    fn constant(&self, name: &str) -> Option<&(String, Value, Option<Box<Ty>>)> {
        self.item.consts.iter().find(|(k, ..)| k == name)
    }

    pub(crate) fn object(&self, name: &str) -> Option<String> {
        candidates(&self.item.scope, name).find(|c| self.known.objects.contains(c))
    }

    fn declared_name(&self, name: &str) -> Option<String> {
        candidates(&self.item.scope, name).find(|c| self.known.declared.contains(c))
    }

    fn named_constant(&self, name: &str) -> Option<String> {
        let found =
            candidates(&self.item.scope, name).find(|c| self.known.constants.contains_key(c))?;
        self.known.used.borrow_mut().insert(found.clone());
        Some(ident(&found))
    }

    /// Text for a simple name used at `at`, unless it stays as it is.
    fn simple(&self, name: &str, at: &SyntaxNode, selected: bool) -> Option<String> {
        if self.is_local(name, at) {
            return None;
        }
        if let Some(found) = self.declared_name(name) {
            return Some(ident(&found));
        }
        if let Some((_, v, ty)) = self.constant(name) {
            // Selecting from an array or a structure takes a name.
            let structured =
                matches!(v, Value::Array(_)) || ty.as_ref().is_some_and(|t| !t.members.is_empty());
            if structured {
                if let Some(text) = self.named_constant(name) {
                    return Some(text);
                }
            }
            return Some(match (v, ty) {
                // LRM A.8.4: a concatenation takes a select, a literal does not.
                (Value::Logic(v), _) if selected => {
                    format!("{{{}'b{}}}", v.width(), v.to_binary_string())
                }
                (v, Some(ty)) => typed_value(v, ty, &self.types),
                (v, None) => value_text(v),
            });
        }
        let found = candidates(&self.item.scope, name)
            .find(|c| self.known.objects.contains(c) || self.known.children.contains_key(c))?;
        (found != name || !simple_name(name)).then(|| ident(&found))
    }

    fn chain(&self, e: &SyntaxNode) -> Option<String> {
        match e.kind() {
            SyntaxKind::NameExpr => match ast::path_segments(e).as_slice() {
                [n] if !self.is_local(n, e) => Some(n.clone()),
                _ => None,
            },
            SyntaxKind::MemberExpr => {
                let base = ast::exprs(e).into_iter().next()?;
                Some(format!("{}.{}", self.chain(&base)?, ast::name_of(e)?))
            }
            SyntaxKind::SelectExpr => {
                let sub = ast::exprs(e);
                if sub.len() != 2 || ast::has_token(e, SyntaxKind::Colon) {
                    return None;
                }
                let base = self.chain(sub.first()?)?;
                let index = sub.get(1)?;
                let i = match index.kind() {
                    SyntaxKind::LiteralExpr => ast::text(index).parse::<i64>().ok()?,
                    SyntaxKind::NameExpr => {
                        let n = ast::path_segments(index).pop()?;
                        if self.is_local(&n, index) {
                            return None;
                        }
                        self.constant(&n)?.1.as_i64()?
                    }
                    _ => return None,
                };
                Some(format!("{base}[{i}]"))
            }
            _ => None,
        }
    }
}

/// Whether `e` is what its parent selects from.
fn is_selected(e: &SyntaxNode) -> bool {
    e.parent()
        .is_some_and(|p| p.kind() == SyntaxKind::SelectExpr && ast::exprs(&p).first() == Some(e))
}

/// Whether `e` is the key of an assignment pattern item, which can be the
/// name of a member.
fn is_key(e: &SyntaxNode) -> bool {
    e.parent().is_some_and(|p| {
        p.kind() == SyntaxKind::PatternItem
            && ast::has_token(&p, SyntaxKind::Colon)
            && ast::exprs(&p).first() == Some(e)
    })
}

impl Rename for ItemNames<'_> {
    fn reference(&self, e: &SyntaxNode) -> Option<String> {
        match e.kind() {
            SyntaxKind::TypeName => match ast::path_segments(e).as_slice() {
                [n] if !self.is_local(n, e) => self.declared_name(n).map(|t| ident(&t)),
                _ => None,
            },
            SyntaxKind::NameExpr => match ast::path_segments(e).as_slice() {
                [n] if is_key(e) && self.constant(n).is_none() => None,
                [n] => self.simple(n, e, is_selected(e)),
                _ => None,
            },
            SyntaxKind::MemberExpr | SyntaxKind::SelectExpr => {
                let text = self.chain(e)?;
                let object = candidates(&self.item.scope, &text)
                    .find_map(|c| self.known.path_text(self.known.inst, &c));
                object
                    .or_else(|| self.declared_name(&text).map(|t| ident(&t)))
                    .or_else(|| self.named_constant(&text))
            }
            _ => None,
        }
    }

    fn declared(&self, name: &SyntaxNode) -> Option<String> {
        use SyntaxKind::*;
        let owner = name.parent()?;
        if self.item.scope.is_empty() {
            return None;
        }
        let renamed = match owner.kind() {
            HierInstance | GateInstance => true,
            SeqBlock | ParBlock | TypedefDecl | FunctionDecl | TaskDecl | LetDecl | Enumerator
            | ParamAssign => scope_of(&owner, &self.root).is_none_or(|s| s == owner),
            _ => false,
        };
        renamed.then(|| {
            ident(&format!(
                "{}.{}",
                self.item.scope,
                ast::name_text(name).unwrap_or_default()
            ))
        })
    }

    fn connection(&self, arg: &SyntaxNode) -> Option<(String, String)> {
        let port = ast::name_of(arg)?;
        Some((ident(&port), self.simple(&port, arg, false)?))
    }

    fn wildcard(&self, arg: &SyntaxNode) -> Vec<(String, String)> {
        let given: HashSet<String> = arg
            .parent()
            .iter()
            .flat_map(|p| p.children())
            .filter_map(|a| ast::name_of(&a))
            .collect();
        self.ports
            .iter()
            .filter(|p| !given.contains(*p))
            .filter_map(|p| Some((ident(p), self.simple(p, arg, false)?)))
            .collect()
    }
}
