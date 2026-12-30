// SPDX-License-Identifier: Apache-2.0
use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};

use verilox_elab::internal::{
    around, block_decls, block_path, interface_ports, items, position, Item,
};
use verilox_elab::{Design, InstanceId, ParamValue, Ty, Value};
use verilox_hir::internal as ast;
use verilox_hir::{DefKind, Library};
use verilox_syntax::{SyntaxKind, SyntaxNode};

use crate::elab_emit::{ident, simple_name, typed_value, value_text, Types};
use crate::printer::Rename;

/// Names an instance gives its objects, relative to the instance.
pub(crate) struct Known<'a> {
    design: &'a Design,
    lib: &'a Library,
    inst: InstanceId,
    /// Functions and tasks in generate blocks of the instances above.
    functions_above: OnceCell<HashSet<String>>,
    /// Names of the written modules.
    modules: &'a HashMap<InstanceId, String>,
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

/// What a hierarchical path is written as.
enum Path {
    Name(String),
    /// A constant of a generate block, which is not written with a name, or
    /// of an instance above, which can have another name for each reader.
    Value(Value),
}

/// Text for a constant that takes the place of its name.
fn constant_text(value: &Value, selected: bool) -> String {
    match value {
        // LRM A.8.4: a concatenation takes a select, a literal does not.
        Value::Logic(v) if selected => format!("{{{}'b{}}}", v.width(), v.to_binary_string()),
        v => value_text(v),
    }
}

/// The name, with the blank that ends an escaped one (LRM 5.6.1).
pub fn closed_ident(name: &str) -> String {
    let mut text = ident(name);
    if text.starts_with('\\') {
        text.push(' ');
    }
    text
}

impl<'a> Known<'a> {
    pub(crate) fn new(
        design: &'a Design,
        lib: &'a Library,
        inst: InstanceId,
        modules: &'a HashMap<InstanceId, String>,
    ) -> Self {
        Known {
            design,
            lib,
            inst,
            functions_above: OnceCell::new(),
            modules,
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
        self.elements(&full).min_by_key(|id| position(*id))
    }

    /// The elements of the instance array at the path `array`.
    pub(crate) fn elements(&self, array: &str) -> impl Iterator<Item = InstanceId> + '_ {
        let start = format!("{array}[");
        let elements = self.children.iter();
        elements.filter_map(move |(k, id)| k.starts_with(&start).then_some(*id))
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
                return format!("{}{}", closed_ident(&rel[..i]), &rel[i..]);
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

    /// The instances above this one, innermost first, each with the path in it
    /// that leads here.
    fn above(&self) -> impl Iterator<Item = (InstanceId, &str)> + '_ {
        let next = |&(id, _): &(InstanceId, _)| around(self.design, id);
        std::iter::successors(around(self.design, self.inst), next)
    }

    /// The path `path` through an instance above this one, or through a scope
    /// around one, of a function or task when it is `called`.
    fn path_above(&self, path: &str, called: bool) -> Option<Path> {
        let (first, rest) = path.split_once('.')?;
        for (id, place) in self.above() {
            let inst = &self.design[id];
            let scope = place.rsplit_once('.').map_or("", |(scope, _)| scope);
            for full in candidates(scope, path) {
                if called && self.nearest_function(&full) == Some(id) {
                    return Some(Path::Name(ident(&full)));
                }
                match self.path_text(id, &full) {
                    Some(Path::Name(below)) => {
                        let module = self.modules.get(&id)?;
                        return Some(Path::Name(format!("{}.{below}", closed_ident(module))));
                    }
                    Some(value) => return Some(value),
                    None => {}
                }
                let member = full.rsplit_once('.');
                let constant = member.and_then(|(child, name)| {
                    let child = self.instance_at(id, child)?;
                    self.constant_of(child, name)
                });
                if constant.is_some() {
                    return constant;
                }
            }
            let name = around(self.design, id).map_or(inst.name.as_str(), |(_, place)| {
                place.rsplit_once('.').map_or(place, |(_, name)| name)
            });
            if name != first && inst.definition != first {
                continue;
            }
            let module = self.modules.get(&id).filter(|_| name != first);
            let first = module.map_or(first, String::as_str);
            // By its simple name, a function is found from each instance of
            // this module, whatever module is written around it.
            if called && self.nearest_function(rest) == Some(id) {
                return Some(Path::Name(ident(rest)));
            }
            let constant = self.constant_of(id, rest);
            if constant.is_some() {
                return constant;
            }
            // What a module declares outside generate blocks keeps its name.
            let own = || (!rest.contains(['.', '['])).then(|| Path::Name(ident(rest)));
            return Some(match self.path_text(id, rest).or_else(own)? {
                Path::Name(rest) => Path::Name(format!("{}.{rest}", closed_ident(first))),
                value => value,
            });
        }
        None
    }

    /// The instance at the path `rel` below `inst`.
    fn instance_at(&self, inst: InstanceId, rel: &str) -> Option<InstanceId> {
        let inst = self.design[inst].module.unwrap_or(inst);
        self.child_of(inst, rel).or_else(|| {
            rel.match_indices('.').find_map(|(i, _)| {
                let child = self.child_of(inst, &rel[..i])?;
                self.instance_at(child, &rel[i + 1..])
            })
        })
    }

    /// A parameter or enum constant of an instance, unless it takes a name to
    /// select from.
    fn constant_of(&self, inst: InstanceId, name: &str) -> Option<Path> {
        let inst = &self.design[inst];
        let param = inst.params.iter().find(|p| p.name == name);
        if let Some(ParamValue::Value(value, ty)) = param.map(|p| &p.value) {
            let plain = ty.unpacked.is_empty() && ty.members.is_empty();
            return plain.then(|| Path::Value(value.clone()));
        }
        let mut enums = inst.signals.iter().flat_map(|s| s.ty.enum_values.iter());
        let (_, value) = enums.find(|(n, _)| n == name)?;
        Some(Path::Value(Value::Logic(value.clone())))
    }

    /// The instance above in which an unqualified call finds the function or
    /// task written as `name`.
    fn nearest_function(&self, name: &str) -> Option<InstanceId> {
        let (scope, last) = name.rsplit_once('.').unwrap_or(("", name));
        let has = |id: InstanceId| {
            let mut decls = block_decls(&self.design[id]).iter();
            let def = self.lib.find(&self.design[id].definition);
            match scope {
                "" => def.is_some_and(|d| declares_function(&d.node, name)),
                _ => decls.any(|d| d.scope == scope && self.is_function(d, last)),
            }
        };
        if scope.is_empty() && self.outside_modules(name) || has(self.inst) {
            return None;
        }
        self.above().map(|(id, _)| id).find(|id| has(*id))
    }

    /// Whether a package or the compilation unit has a function `name`.
    fn outside_modules(&self, name: &str) -> bool {
        let definitions = self.lib.definitions.iter();
        let mut packages = definitions.filter(|d| d.kind == DefKind::Package);
        packages.any(|d| declares_function(&d.node, name))
            || self.lib.unit_items().any(|n| is_named_function(&n, name))
    }

    fn is_function(&self, item: &Item, name: &str) -> bool {
        let node = item.node(self.lib);
        node.is_some_and(|n| is_named_function(&n, name))
    }

    /// A function or task `name` that this module does not declare, when a
    /// generate block around the instance or one above it does.
    fn function_above(&self, name: &str) -> Option<String> {
        let functions = self.functions_above.get_or_init(|| {
            let decls = self
                .above()
                .flat_map(|(id, _)| block_decls(&self.design[id]));
            let functions = decls.filter_map(|d| d.node(self.lib)).filter(is_function);
            functions.filter_map(|n| ast::name_of(&n)).collect()
        });
        if !functions.contains(name) {
            return None;
        }
        let declares = |id: InstanceId| {
            let def = self.lib.find(&self.design[id].definition);
            def.is_some_and(|d| declares_function(&d.node, name))
        };
        if declares(self.inst) || self.outside_modules(name) {
            return None;
        }
        for (above, place) in self.above() {
            let scope = place.rsplit_once('.').map_or("", |(scope, _)| scope);
            for full in candidates(scope, name) {
                if full == name {
                    if declares(above) {
                        return None;
                    }
                    continue;
                }
                let found = block_decls(&self.design[above]).iter().any(|item| {
                    full.strip_suffix(name)
                        .is_some_and(|s| s.trim_end_matches('.') == item.scope)
                        && self.is_function(item, name)
                });
                if found {
                    return Some(ident(&full));
                }
            }
        }
        None
    }

    /// Splits a path into a named block of a procedure in a generate block,
    /// which has the name of both, after the block.
    fn block_in_scope<'r>(&self, inst: InstanceId, rel: &'r str) -> Option<(&'r str, &'r str)> {
        items(&self.design[inst]).iter().find_map(|item| {
            let rest = rel.strip_prefix(item.scope.as_str())?.strip_prefix('.')?;
            let (label, below) = rest.split_once('.').filter(|(_, b)| !b.contains('['))?;
            let node = item.node(self.lib)?;
            let found = labels(&node).any(|l| l == label);
            found.then(|| (&rel[..rel.len() - below.len() - 1], below))
        })
    }

    /// Text for the signal, child instance or constant at the path `rel` below
    /// `inst`.
    fn path_text(&self, inst: InstanceId, rel: &str) -> Option<Path> {
        let inst = self.design[inst].module.unwrap_or(inst);
        let own = inst == self.inst;
        let signal = match !own || self.objects.contains(rel) {
            true => self.design[inst].signal(rel),
            false => None,
        };
        let into_block = |block: &str, below: &str| {
            let below: Vec<String> = below.split('.').map(ident).collect();
            let block = closed_ident(block);
            Some(Path::Name(format!("{block}.{}", below.join("."))))
        };
        if let Some((block, below)) = signal.and_then(block_path) {
            return into_block(block, below);
        }
        if signal.is_some() {
            return Some(Path::Name(ident(rel)));
        }
        if self.child_of(inst, rel).is_some() {
            return Some(Path::Name(self.child_text(inst, rel)));
        }
        if let Some((scope, name)) = rel.rsplit_once('.').filter(|_| !own) {
            let decls = block_decls(&self.design[inst]).iter();
            let mut consts = decls.filter(|d| d.scope == scope).flat_map(|d| &d.consts);
            if let Some((_, value, _)) = consts.find(|(n, ..)| n == name) {
                return Some(Path::Value(value.clone()));
            }
            let mut decls = block_decls(&self.design[inst]).iter();
            if decls.any(|d| d.scope == scope && self.is_function(d, name)) {
                return Some(Path::Name(ident(rel)));
            }
        }
        let below = rel.match_indices('.').find_map(|(i, _)| {
            let child = self.child_of(inst, &rel[..i])?;
            let below = self.path_text(child, &rel[i + 1..])?;
            let mut head = self.child_text(inst, &rel[..i]);
            if head.starts_with('\\') && !head.ends_with(']') {
                head.push(' ');
            }
            Some(match below {
                Path::Name(below) => Path::Name(format!("{head}.{below}")),
                value => value,
            })
        });
        below.or_else(|| {
            let (block, below) = self.block_in_scope(inst, rel).filter(|_| !own)?;
            into_block(block, below)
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

fn is_function(n: &SyntaxNode) -> bool {
    matches!(n.kind(), SyntaxKind::FunctionDecl | SyntaxKind::TaskDecl)
}

fn is_named_function(n: &SyntaxNode, name: &str) -> bool {
    is_function(n) && ast::name_of(n).as_deref() == Some(name)
}

/// Whether a module or package declares a function or task `name` outside
/// generate blocks.
fn declares_function(definition: &SyntaxNode, name: &str) -> bool {
    definition.children().any(|n| {
        is_named_function(&n, name)
            || n.kind() == SyntaxKind::GenerateRegion
                && n.children().any(|n| is_named_function(&n, name))
    })
}

/// Whether a statement can have a name, which the scope around it holds.
fn has_label(k: SyntaxKind) -> bool {
    use SyntaxKind::*;
    matches!(k, SeqBlock | ParBlock | LabeledStmt)
}

/// Whether a node is a scope of its own for a name that `owner` declares in
/// it. A branch is one only for the variables of its pattern (LRM 12.6).
fn opens_scope(n: &SyntaxNode, owner: SyntaxKind) -> bool {
    use SyntaxKind::*;
    match n.kind() {
        SeqBlock | ParBlock => n
            .children()
            .any(|c| matches!(c.kind(), Name | DataDecl | ParamDecl | TypedefDecl)),
        ForStmt => ast::child(n, ForInit).is_some_and(|i| ast::name_of(&i).is_some()),
        ForeachStmt | FunctionDecl | TaskDecl | LetDecl => true,
        CaseItem | IfStmt | ConditionalExpr => owner == VarPattern,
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
            | ParamAssign => true,
            k => has_label(k),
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
    let skip = usize::from(has_label(owner.kind()));
    let outer = root.parent();
    owner
        .ancestors()
        .skip(skip)
        .take_while(|a| Some(a) != outer.as_ref())
        .find(|n| opens_scope(n, owner.kind()))
}

/// Labels of the blocks in an item that no other scope of the item holds.
pub(crate) fn labels(root: &SyntaxNode) -> impl Iterator<Item = String> + '_ {
    root.descendants()
        .filter(|n| has_label(n.kind()) && scope_of(n, root).is_none())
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
    /// Those among them that are 1 or 0 when they are left open.
    pub(crate) pulled: HashMap<String, &'static str>,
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
            pulled: HashMap::new(),
        }
    }

    fn is_local(&self, name: &str, at: &SyntaxNode) -> bool {
        self.locals
            .get(name)
            .is_some_and(|scopes| at.ancestors().any(|a| scopes.contains(&a)))
    }

    /// Whether the keys of the pattern that `key` is in are members of one
    /// structure.
    fn is_member_key(&self, key: &SyntaxNode) -> bool {
        fn has(ty: &Ty, keys: &[String]) -> bool {
            let member = |k: &String| ty.members.iter().any(|m| m.name == *k);
            keys.iter().all(member) || ty.members.iter().any(|m| has(&m.ty, keys))
        }
        let Some(pattern) = key.parent().and_then(|item| item.parent()) else {
            return false;
        };
        let keys = pattern.children().filter_map(|item| item.first_child());
        let keys: Vec<String> = keys
            .filter(ast::is_pattern_key)
            .filter_map(|k| ast::path_segments(&k).pop())
            .collect();
        let inst = &self.known.design[self.known.inst];
        inst.signals.iter().any(|s| has(&s.ty, &keys))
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

    /// Whether `name` is a signal, an instance, an interface port or a constant
    /// of the module.
    fn declares(&self, name: &str) -> bool {
        let known = |c: String| {
            self.known.objects.contains(&c)
                || self.known.children.contains_key(&c)
                || self.known.constants.contains_key(&c)
        };
        let mut ports = interface_ports(&self.known.design[self.known.inst]).iter();
        self.constant(name).is_some()
            || candidates(&self.item.scope, name).any(known)
            || ports.any(|p| p.port == name)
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
                (v, Some(ty)) if !(selected && matches!(v, Value::Logic(_))) => {
                    typed_value(v, ty, &self.types)
                }
                (v, _) => constant_text(v, selected),
            });
        }
        let found = candidates(&self.item.scope, name)
            .find(|c| self.known.objects.contains(c) || self.known.children.contains_key(c))?;
        (found != name || !simple_name(name)).then(|| ident(&found))
    }

    fn param(&self, name: &str) -> Option<i64> {
        let inst = &self.known.design[self.known.inst];
        match &inst.params.iter().find(|p| p.name == name)?.value {
            ParamValue::Value(v, _) => v.as_i64(),
            _ => None,
        }
    }

    /// The value of a constant index, such as `i - 1` in a generate loop.
    fn index(&self, e: &SyntaxNode) -> Option<i64> {
        let operands: Vec<SyntaxNode> = ast::exprs(e).collect();
        match (e.kind(), operands.as_slice()) {
            (SyntaxKind::LiteralExpr, _) => ast::text(e).parse().ok(),
            (SyntaxKind::NameExpr, _) => {
                let n = ast::path_segments(e).pop()?;
                match self.is_local(&n, e) {
                    true => None,
                    false => match self.constant(&n) {
                        Some((_, value, _)) => value.as_i64(),
                        None => self.param(&n),
                    },
                }
            }
            (SyntaxKind::ParenExpr, [x]) => self.index(x),
            (SyntaxKind::BinaryExpr, [a, b]) => {
                let (a, b) = (self.index(a)?, self.index(b)?);
                match ast::operator(e)? {
                    SyntaxKind::Plus => a.checked_add(b),
                    SyntaxKind::Minus => a.checked_sub(b),
                    SyntaxKind::Star => a.checked_mul(b),
                    SyntaxKind::Slash => a.checked_div(b),
                    SyntaxKind::Percent => a.checked_rem(b),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn chain(&self, e: &SyntaxNode) -> Option<String> {
        match e.kind() {
            SyntaxKind::NameExpr => match ast::path_segments(e).as_slice() {
                [n] if !self.is_local(n, e) => Some(n.clone()),
                _ => None,
            },
            SyntaxKind::MemberExpr => {
                let base = ast::first_expr(e)?;
                // From the top, a path has the name of the top module first.
                if base.kind() == SyntaxKind::SystemCallExpr && ast::text(&base) == "$root" {
                    return ast::name_of(e);
                }
                Some(format!("{}.{}", self.chain(&base)?, ast::name_of(e)?))
            }
            SyntaxKind::SelectExpr => {
                let sub: Vec<SyntaxNode> = ast::exprs(e).collect();
                if sub.len() != 2 || ast::has_token(e, SyntaxKind::Colon) {
                    return None;
                }
                let own = sub.first().filter(|b| b.kind() == SyntaxKind::NameExpr);
                let own = own.and_then(|b| ast::path_segments(b).pop());
                if own.is_some_and(|n| self.object(&n).is_some()) {
                    return None;
                }
                let base = self.chain(sub.first()?)?;
                let index = sub.get(1)?;
                let i = self.index(index)?;
                Some(format!("{base}[{i}]"))
            }
            _ => None,
        }
    }
}

/// Whether `e` is what its parent selects from.
fn is_selected(e: &SyntaxNode) -> bool {
    e.parent().is_some_and(|p| {
        p.kind() == SyntaxKind::SelectExpr && ast::first_expr(&p).as_ref() == Some(e)
    })
}

fn is_called(e: &SyntaxNode) -> bool {
    e.parent().is_some_and(|p| {
        matches!(p.kind(), SyntaxKind::CallExpr | SyntaxKind::ExprStmt)
            && p.children().next().as_ref() == Some(e)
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
                [n] if ast::is_pattern_key(e)
                    && (self.constant(n).is_none() || self.is_member_key(e)) =>
                {
                    None
                }
                [n] => self.simple(n, e, is_selected(e)).or_else(|| {
                    let called = is_called(e) && !self.is_local(n, e);
                    called.then(|| self.known.function_above(n))?
                }),
                _ => None,
            },
            SyntaxKind::MemberExpr | SyntaxKind::SelectExpr => {
                let text = self.chain(e)?;
                let object = candidates(&self.item.scope, &text)
                    .find_map(|c| self.known.path_text(self.known.inst, &c));
                let first = text.split(['.', '[']).next().unwrap_or_default();
                let above = || {
                    let path = self.known.path_above(&text, is_called(e));
                    path.filter(|_| !self.declares(first))
                };
                object
                    .or_else(above)
                    .map(|path| match path {
                        Path::Name(text) => text,
                        Path::Value(value) => constant_text(&value, is_selected(e)),
                    })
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
            SeqBlock | ParBlock | LabeledStmt | TypedefDecl | FunctionDecl | TaskDecl | LetDecl
            | Enumerator | ParamAssign => scope_of(&owner, &self.root).is_none_or(|s| s == owner),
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

    fn open(&self, arg: &SyntaxNode) -> Option<&'static str> {
        let port = ast::name_of(arg).or_else(|| {
            let before = std::iter::successors(arg.prev_sibling(), |a| a.prev_sibling());
            self.ports.get(before.count()).cloned()
        });
        self.pulled.get(&port?).copied()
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
