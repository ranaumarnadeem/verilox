// SPDX-License-Identifier: Apache-2.0
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};

use verilox_elab::internal::{
    around, block_decls, block_path, inner_name, interface_ports, item_names, items, position, Item,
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
    /// What the module declares outside generate blocks besides signals and
    /// instances, when the names of the module are marked.
    pub(crate) marked: Option<HashSet<String>>,
    /// Whether some reference is a path that leads out of the module or into a
    /// block of a procedure.
    pub(crate) has_paths: Cell<bool>,
    imports: OnceCell<Imports>,
    /// Whether a name that is written needs the imports of the module.
    pub(crate) needs_imports: Cell<bool>,
    /// The names that something outside the module declares.
    pub(crate) outside: RefCell<BTreeSet<String>>,
}

/// What a module imports from packages.
#[derive(Default)]
struct Imports {
    /// The package of each name that is imported by itself.
    names: HashMap<String, String>,
    /// The packages that are imported as a whole, with their own names.
    packages: Vec<(String, HashSet<String>)>,
    /// Whether one of them offers names of others too.
    has_exports: bool,
}

impl Imports {
    fn new(lib: &Library, module: &str) -> Imports {
        let mut out = Imports::default();
        let module = lib.find(module);
        let decls = module.into_iter().flat_map(|d| d.node.children());
        let decls = decls.filter(|n| n.kind() == SyntaxKind::ImportDecl);
        let items =
            decls.flat_map(|d| ast::children(&d, SyntaxKind::ImportItem).collect::<Vec<_>>());
        for item in items {
            let (Some(package), name) = item_names(&item) else {
                continue;
            };
            if let Some(name) = name {
                out.names.insert(name, package);
                continue;
            }
            let nodes = lib.find_package(&package).into_iter();
            let mut names = HashSet::new();
            for n in nodes.flat_map(|d| d.node.children()) {
                out.has_exports |= n.kind() == SyntaxKind::ExportDecl;
                names.extend(ast::name_of(&n));
                if !is_function(&n) {
                    let declared = n.descendants().filter(declares_in_package);
                    names.extend(declared.filter_map(|n| ast::name_of(&n)));
                }
            }
            if out.packages.iter().all(|(p, _)| *p != package) {
                out.packages.push((package, names));
            }
        }
        out
    }
}

/// Before and after a marked name, which is not escaped.
pub const MARKS: [char; 2] = ['\u{1}', '\u{2}'];

/// The name of something that the module holds.
pub(crate) fn own_text(name: &str, marked: bool) -> String {
    match marked {
        true => format!("{}{name}{}", MARKS[0], MARKS[1]),
        false => ident(name),
    }
}

/// What a hierarchical path is written as.
enum Path {
    /// A signal of this module.
    Own(String),
    Name(String),
    /// A constant of a generate block, which is not written with a name, or
    /// of an instance above, which can have another name for each reader.
    Value(Value),
}

impl Path {
    /// The path as another module writes it.
    fn into_name(self) -> Path {
        match self {
            Path::Own(name) => Path::Name(ident(&name)),
            other => other,
        }
    }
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
            marked: None,
            has_paths: Cell::new(false),
            imports: OnceCell::new(),
            needs_imports: Cell::new(false),
            outside: RefCell::default(),
        }
    }

    /// The name of something that a package declares with the package in front,
    /// so that it does not need the imports of the module.
    fn imported(&self, name: &str) -> Option<String> {
        let imports = self.imports.get_or_init(|| {
            let inst = &self.design[self.inst];
            Imports::new(self.lib, &inst.definition)
        });
        let packages = imports.packages.iter();
        let mut found = packages.filter(|(_, names)| names.contains(name));
        let package = match (imports.names.get(name), found.next(), found.next()) {
            (Some(package), ..) | (None, Some((package, _)), None) => package,
            (None, None, _) if !imports.has_exports => return None,
            _ => {
                self.needs_imports.set(true);
                return None;
            }
        };
        Some(format!("{}::{}", ident(package), ident(name)))
    }

    /// The text for a name that the module does not declare, unless it stays.
    fn outside(&self, name: &str) -> Option<String> {
        self.marked.as_ref()?;
        let imported = self.imported(name);
        if imported.is_none() {
            self.outside.borrow_mut().insert(name.to_string());
        }
        imported
    }

    /// The name here of a signal that the module declares as `name`.
    fn object(&self, name: &str) -> Option<String> {
        let name = inner_name(&self.design[self.inst], name);
        self.objects.contains(name).then(|| name.to_string())
    }

    /// The text for a name of this module.
    pub(crate) fn own(&self, name: &str) -> String {
        own_text(name, self.marked.is_some())
    }

    /// Whether `name` is marked and only the declaration of the module tells
    /// that it is one of its names.
    fn is_marked(&self, name: &str) -> bool {
        self.marked.as_ref().is_some_and(|m| m.contains(name))
    }

    /// The child that the instance `hier` creates in `scope`, the first one
    /// of an array.
    pub(crate) fn child(&self, scope: &str, hier: &SyntaxNode) -> Option<InstanceId> {
        let full = name_in(scope, ast::name_of(hier)?);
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

    /// What the instance `hier` creates in `scope`, the leftmost element of an
    /// array first.
    pub(crate) fn created(&self, scope: &str, hier: &SyntaxNode) -> Vec<InstanceId> {
        if ast::child(hier, SyntaxKind::UnpackedDim).is_none() {
            return self.child(scope, hier).into_iter().collect();
        }
        let full = name_in(scope, ast::name_of(hier).unwrap_or_default());
        let mut all: Vec<InstanceId> = self.elements(&full).collect();
        all.sort_by_key(|id| position(*id));
        all
    }

    /// Whether `inst` creates an instance array named `rel`.
    fn is_array(&self, inst: InstanceId, rel: &str) -> bool {
        items(&self.design[inst]).iter().any(|item| {
            // An escaped name can have periods.
            let name = match item.scope.as_str() {
                "" => Some(rel),
                scope => rel.strip_prefix(scope).and_then(|r| r.strip_prefix('.')),
            };
            let node = name.and_then(|_| item.node(self.lib));
            let array = |h: SyntaxNode| {
                ast::child(&h, SyntaxKind::UnpackedDim).is_some()
                    && ast::name_of(&h).as_deref() == name
            };
            node.is_some_and(|n| ast::children(&n, SyntaxKind::HierInstance).any(array))
        })
    }

    /// The child `rel` of `inst` as the output names it, with the blank that
    /// ends an escaped name.
    fn child_text(&self, inst: InstanceId, rel: &str) -> String {
        let indexes = rel.match_indices('[').map(|(i, _)| i);
        let last_name = rel.rfind('.').unwrap_or(0);
        for i in indexes.filter(|i| *i > last_name) {
            if self.is_array(inst, &rel[..i]) {
                return format!("{}{}", closed_ident(&rel[..i]), &rel[i..]);
            }
        }
        closed_ident(rel)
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
                match self.path_text(id, &full).map(Path::into_name) {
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
            let found = self.path_text(id, rest).map(Path::into_name);
            return Some(match found.or_else(own)? {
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
        let object = inner_name(&self.design[inst], rel);
        let signal = match !own || self.objects.contains(object) {
            true => self.design[inst].signal(object),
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
            return Some(match own {
                true => Path::Own(object.to_string()),
                false => Path::Name(ident(object)),
            });
        }
        if self.child_of(inst, rel).is_some() {
            let text = self.child_text(inst, rel);
            return Some(Path::Name(text.trim_end().to_string()));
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
            let below = self.path_text(child, &rel[i + 1..])?.into_name();
            let head = self.child_text(inst, &rel[..i]);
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

/// The name of something declared in a generate scope, or outside all of them.
fn name_in(scope: &str, name: String) -> String {
    match scope {
        "" => name,
        _ => format!("{scope}.{name}"),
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

/// Whether a node in a declaration of a package names something in the package.
fn declares_in_package(n: &SyntaxNode) -> bool {
    let of_member = || {
        let parent = n.parent();
        parent.is_some_and(|p| p.kind() == SyntaxKind::StructMember)
    };
    match n.kind() {
        SyntaxKind::Enumerator | SyntaxKind::ParamAssign => true,
        SyntaxKind::Declarator => !of_member(),
        _ => false,
    }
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

/// An input port that is `'0` or `'1` when it is left open.
pub(crate) struct Pulled {
    pub(crate) value: &'static str,
    pub(crate) has_default: bool,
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
    pub(crate) pulled: HashMap<String, Pulled>,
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
        candidates(&self.item.scope, name).find_map(|c| self.known.object(&c))
    }

    fn declared_name(&self, name: &str) -> Option<String> {
        candidates(&self.item.scope, name).find(|c| self.known.declared.contains(c))
    }

    fn named_constant(&self, name: &str) -> Option<String> {
        let found =
            candidates(&self.item.scope, name).find(|c| self.known.constants.contains_key(c))?;
        self.known.used.borrow_mut().insert(found.clone());
        Some(self.known.own(&found))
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
            return Some(self.known.own(&found));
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
        let found = candidates(&self.item.scope, name).find_map(|c| {
            let object = self.known.object(&c);
            object.or_else(|| self.known.children.contains_key(&c).then_some(c))
        });
        let found = found.or_else(|| self.known.is_marked(name).then(|| name.to_string()))?;
        let written = found == name && simple_name(name) && self.known.marked.is_none();
        (!written).then(|| self.known.own(&found))
    }

    /// The key of a pattern, unless it stays as it is.
    fn key(&self, name: &str, key: &SyntaxNode) -> Option<String> {
        let index = self.known.is_marked(name)
            && self.object(name).is_none()
            && !self.is_local(name, key)
            && !self.is_member_key(key);
        if !index && self.known.marked.is_some() && self.known.imported(name).is_some() {
            self.known.needs_imports.set(true);
        }
        index.then(|| self.known.own(name))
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
                [n] if !self.is_local(n, e) => {
                    let marked = || self.known.is_marked(n).then(|| n.clone());
                    let found = self.declared_name(n).or_else(marked);
                    let found = found.map(|t| self.known.own(&t));
                    found.or_else(|| self.known.outside(n))
                }
                _ => None,
            },
            SyntaxKind::NameExpr => match ast::path_segments(e).as_slice() {
                [n] if ast::is_pattern_key(e)
                    && (self.constant(n).is_none() || self.is_member_key(e)) =>
                {
                    self.key(n, e)
                }
                [n] => self.simple(n, e, is_selected(e)).or_else(|| {
                    if self.is_local(n, e) {
                        return None;
                    }
                    let above = is_called(e).then(|| self.known.function_above(n));
                    if let Some(above) = above.flatten() {
                        self.known.has_paths.set(true);
                        return Some(above);
                    }
                    let imported = self.known.outside(n);
                    let is_marked = self.known.marked.is_some();
                    if is_marked && is_called(e) && imported.is_none() {
                        // Else a module above declares it.
                        let known = self.known.outside_modules(n);
                        self.known
                            .has_paths
                            .set(self.known.has_paths.get() || !known);
                    }
                    imported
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
                        Path::Own(name) => self.known.own(&name),
                        Path::Name(text) => {
                            self.known.has_paths.set(true);
                            text
                        }
                        Path::Value(value) => constant_text(&value, is_selected(e)),
                    })
                    .or_else(|| self.declared_name(&text).map(|t| self.known.own(&t)))
                    .or_else(|| self.named_constant(&text))
                    .or_else(|| {
                        let into_child = candidates(&self.item.scope, first)
                            .any(|c| self.known.children.contains_key(&c));
                        let inside = self.declares(first) || self.known.is_marked(first);
                        let known = || inside || self.known.imported(first).is_some();
                        if into_child || !known() {
                            self.known.has_paths.set(true);
                        }
                        None
                    })
            }
            _ => None,
        }
    }

    fn declared(&self, name: &SyntaxNode) -> Option<String> {
        use SyntaxKind::*;
        let owner = name.parent()?;
        if self.item.scope.is_empty() && self.known.marked.is_none() {
            return None;
        }
        let renamed = match owner.kind() {
            HierInstance | GateInstance => true,
            SeqBlock | ParBlock | LabeledStmt | TypedefDecl | FunctionDecl | TaskDecl | LetDecl
            | Enumerator | ParamAssign => scope_of(&owner, &self.root).is_none_or(|s| s == owner),
            _ => false,
        };
        renamed.then(|| {
            let name = ast::name_text(name).unwrap_or_default();
            self.known.own(&name_in(&self.item.scope, name))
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
        let pulled = self.pulled.get(&port?)?;
        // A blank place takes the default, `.p()` leaves the port open.
        let is_open = arg.kind() == SyntaxKind::NamedArg || !pulled.has_default;
        is_open.then_some(pulled.value)
    }

    fn wildcard(&self, arg: &SyntaxNode) -> Vec<(String, String)> {
        let given: HashSet<String> = arg
            .parent()
            .iter()
            .flat_map(|p| p.children())
            .filter_map(|a| ast::name_of(&a))
            .collect();
        let all = self.known.marked.is_some();
        // An empty place of the header has no name to connect.
        let is_open = |p: &String| all || p.starts_with("port$");
        let value = |p: &String| {
            let found = self.simple(p, arg, false);
            found.or_else(|| is_open(p).then(String::new))
        };
        self.ports
            .iter()
            .filter(|p| !given.contains(*p))
            .filter_map(|p| Some((ident(p), value(p)?)))
            .collect()
    }

    fn lists_all(&self) -> bool {
        self.known.marked.is_some()
    }
}
