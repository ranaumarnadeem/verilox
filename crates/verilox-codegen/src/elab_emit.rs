// SPDX-License-Identifier: Apache-2.0
use std::collections::{HashMap, HashSet};

use verilox_diag::Diagnostic;
use verilox_elab::internal::{
    block_decls, elem_name, is_packed, items, name_dims, port_default, pull, supply,
};
use verilox_elab::{
    Base, Design, Direction, Instance, InstanceId, InstanceKind, Param, ParamValue, SignalKind, Ty,
    Value,
};
use verilox_hir::internal as ast;
use verilox_hir::{DefKind, Library};
use verilox_span::Span;
use verilox_syntax::{SyntaxKind, SyntaxNode};

use crate::names::{candidates, labels, ItemNames, Known};
use crate::printer::{layout, Printer, Tok};
use crate::unsupported;

pub(crate) fn simple_name(n: &str) -> bool {
    let mut chars = n.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

/// The name as an identifier, escaped when it is not a simple one.
pub(crate) fn ident(n: &str) -> String {
    if simple_name(n) {
        n.to_string()
    } else {
        format!("\\{n}")
    }
}

fn ident_kind(text: &str) -> SyntaxKind {
    if text.starts_with('\\') {
        SyntaxKind::EscapedIdent
    } else {
        SyntaxKind::Ident
    }
}

pub(crate) fn value_text(v: &Value) -> String {
    match v {
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(value_text).collect();
            format!("'{{{}}}", parts.join(", "))
        }
        other => other.display(),
    }
}

/// The value as an expression of type `ty`: an enum takes no plain number
/// (LRM 6.19.3).
pub(crate) fn typed_value(v: &Value, ty: &Ty, types: &Types) -> String {
    if let Value::Array(items) = v {
        let parts: Vec<String> = items.iter().map(|i| typed_value(i, ty, types)).collect();
        return format!("'{{{}}}", parts.join(", "));
    }
    let name = ty.name.as_deref().and_then(|n| types.name(n));
    match name {
        Some(name) if ty.base == Base::Enum => {
            let gap = if name.starts_with('\\') { " " } else { "" };
            format!("{name}{gap}'({})", value_text(v))
        }
        _ => value_text(v),
    }
}

/// An enum declared in place by a module-level declaration.
fn unnamed_enum(ty: &Ty) -> bool {
    ty.base == Base::Enum && ty.name.is_none() && elem_name(ty).is_none()
}

/// The type names in reach of a scope of a module.
#[derive(Clone, Copy)]
pub(crate) struct Types<'a> {
    def: &'a str,
    /// Declared at the top level of the module.
    module: &'a HashSet<String>,
    /// Declared by generate blocks, relative to the instance.
    blocks: &'a HashSet<String>,
    scope: &'a str,
}

impl<'a> Types<'a> {
    pub(crate) fn new(
        def: &'a str,
        module: &'a HashSet<String>,
        blocks: &'a HashSet<String>,
    ) -> Self {
        Types {
            def,
            module,
            blocks,
            scope: "",
        }
    }

    /// Whether `ty` is written by its name.
    pub(crate) fn names(&self, ty: &Ty) -> bool {
        let name = ty.name.as_deref().or(elem_name(ty).map(|e| e.0));
        name.is_some_and(|n| self.name(n).is_some())
    }

    pub(crate) fn at<'b>(&self, scope: &'b str) -> Types<'b>
    where
        'a: 'b,
    {
        Types { scope, ..*self }
    }

    /// The types in reach of the signal `name`.
    pub(crate) fn around<'b>(&self, name: &'b str) -> Types<'b>
    where
        'a: 'b,
    {
        self.at(name.rfind('.').map_or("", |i| &name[..i]))
    }

    /// The name to write for a named type, unless it is out of reach.
    fn name(&self, full: &str) -> Option<String> {
        if full.contains("::") {
            return Some(full.to_string());
        }
        let Some((def, last)) = full.rsplit_once('.') else {
            return Some(full.to_string());
        };
        if def != self.def {
            return None;
        }
        candidates(self.scope, last)
            .find(|c| self.blocks.contains(c))
            .or_else(|| self.module.contains(last).then(|| last.to_string()))
            .map(|n| ident(&n))
    }
}

/// The types that a module declares outside its generate blocks.
pub(crate) fn module_types(node: Option<&SyntaxNode>, params: &[Param]) -> HashSet<String> {
    let typedefs = node.into_iter().flat_map(|n| n.children());
    params
        .iter()
        .filter(|p| matches!(p.value, ParamValue::Type(_)))
        .map(|p| p.name.clone())
        .chain(
            typedefs
                .filter(|c| c.kind() == SyntaxKind::TypedefDecl)
                .filter_map(|t| ast::name_of(&t)),
        )
        .collect()
}

fn members_text(ty: &Ty, types: &Types) -> String {
    let mut s = match ty.base {
        Base::Union if ty.tag_width > 0 => "union tagged".to_string(),
        Base::Union => "union".to_string(),
        _ => "struct".to_string(),
    };
    if is_packed(ty) {
        s.push_str(" packed");
        if ty.signed {
            s.push_str(" signed");
        }
    }
    s.push_str(" {");
    for m in ty.members.iter() {
        let (t, u) = if ty.tag_width > 0 && m.ty.width() == 0 {
            ("void".to_string(), String::new())
        } else {
            type_text(&m.ty, types)
        };
        s.push_str(&format!(" {t} {}{u} ;", ident(&m.name)));
    }
    s.push_str(" }");
    for (l, r) in &ty.packed {
        s.push_str(&format!(" [{l}:{r}]"));
    }
    s
}

/// Source text of a type, and of its unpacked dimensions to write after
/// the declared name.
/// `event` or `chandle`.
pub(crate) fn keyword_type(ty: &Ty) -> Option<&str> {
    let name = ty.name.as_deref().filter(|_| ty.base == Base::Other);
    name.filter(|n| matches!(*n, "event" | "chandle"))
}

fn type_text(ty: &Ty, types: &Types) -> (String, String) {
    let text = |dims: &[(i64, i64)]| -> String {
        dims.iter().map(|(l, r)| format!("[{l}:{r}]")).collect()
    };
    if let Some(name) = ty.name.as_deref().and_then(|n| types.name(n)) {
        let over = ty.unpacked.len().saturating_sub(name_dims(ty));
        return (name, text(&ty.unpacked[..over]));
    }
    let unpacked = text(&ty.unpacked);
    if let Some((name, over)) = elem_name(ty) {
        if let (Some(mut s), Some(dims)) = (types.name(name), ty.packed.get(..over)) {
            for (l, r) in dims {
                s.push_str(&format!(" [{l}:{r}]"));
            }
            return (s, unpacked);
        }
    }
    if matches!(ty.base, Base::Struct | Base::Union) && !ty.members.is_empty() {
        return (members_text(ty, types), unpacked);
    }
    let atom = |kw: &str, default_signed: bool| {
        if ty.signed == default_signed {
            kw.to_string()
        } else if ty.signed {
            format!("{kw} signed")
        } else {
            format!("{kw} unsigned")
        }
    };
    let mut s = match ty.base {
        Base::Byte => atom("byte", true),
        Base::Shortint => atom("shortint", true),
        Base::Int => atom("int", true),
        Base::Longint => atom("longint", true),
        Base::Integer => atom("integer", true),
        Base::Time => atom("time", false),
        Base::Real => "real".to_string(),
        Base::Shortreal => "shortreal".to_string(),
        Base::String => "string".to_string(),
        Base::Other => keyword_type(ty).unwrap_or("logic").to_string(),
        Base::Bit => "bit".to_string(),
        Base::Reg => "reg".to_string(),
        Base::Struct | Base::Union | Base::Enum if !ty.four_state => "bit".to_string(),
        _ => "logic".to_string(),
    };
    if matches!(
        ty.base,
        Base::Logic | Base::Bit | Base::Reg | Base::Struct | Base::Union | Base::Enum
    ) {
        if ty.signed {
            s.push_str(" signed");
        }
        if ty.packed.is_empty() && ty.elem_width > 1 {
            s.push_str(&format!(" [{}:0]", ty.elem_width - 1));
        }
        for (l, r) in &ty.packed {
            s.push_str(&format!(" [{l}:{r}]"));
        }
    }
    (s, unpacked)
}

pub(crate) struct Spec {
    pub(crate) name: String,
    pub(crate) inst: InstanceId,
}

/// Instances whose contents the design holds, parents first and siblings by
/// path.
fn with_contents(design: &Design) -> Vec<InstanceId> {
    if design.expanded {
        return design.preorder();
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut stack: Vec<InstanceId> = design.tops.iter().rev().copied().collect();
    while let Some(id) = stack.pop() {
        let id = design[id].module.unwrap_or(id);
        if !seen.insert(id) {
            continue;
        }
        out.push(id);
        let mut kids = design[id].children.clone();
        kids.sort_by(|a, b| design[*b].path.cmp(&design[*a].path));
        stack.extend(kids);
    }
    out
}

/// Groups instances by specialization and names one module per group: the
/// definition name when it has one specialization, otherwise the name with
/// its parameter values.
pub(crate) fn specializations(design: &Design) -> (Vec<Spec>, HashMap<InstanceId, String>) {
    let mut keys: Vec<(String, InstanceId)> = Vec::new();
    for id in with_contents(design) {
        let inst = &design[id];
        if inst.kind == InstanceKind::Blackbox {
            continue;
        }
        let key = inst.specialization();
        if !keys.iter().any(|(k, _)| *k == key) {
            keys.push((key, id));
        }
    }
    let mut per_def: HashMap<&str, usize> = HashMap::new();
    for (_, id) in &keys {
        *per_def.entry(design[*id].definition.as_str()).or_default() += 1;
    }
    let mut used: HashMap<String, usize> = HashMap::new();
    let mut specs = Vec::new();
    let mut by_key: HashMap<String, String> = HashMap::new();
    for (key, id) in &keys {
        let inst = &design[*id];
        let mut name = inst.definition.clone();
        if per_def.get(inst.definition.as_str()).copied().unwrap_or(0) > 1 {
            let mut suffix = String::new();
            for p in inst.params.iter().filter(|p| !p.local) {
                let v = p.value.display();
                suffix.push('_');
                suffix.push_str(&p.name);
                suffix.push('_');
                suffix.extend(
                    v.chars()
                        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }),
                );
            }
            name = format!("{name}_{suffix}");
        }
        let n = used.entry(name.clone()).or_default();
        *n += 1;
        if *n > 1 {
            name = format!("{name}_{n}");
        }
        by_key.insert(key.clone(), name.clone());
        specs.push(Spec { name, inst: *id });
    }
    let mut names = HashMap::new();
    for (id, inst) in design.instances() {
        if let Some(n) = by_key.get(&inst.specialization()) {
            names.insert(id, n.clone());
        }
    }
    (specs, names)
}

fn push_text(p: &mut Printer, words: &str, parent: SyntaxKind) {
    let mut lexed = Vec::new();
    for w in words.split_whitespace() {
        lexed.push(w.to_string());
    }
    for w in lexed {
        let kind = if w == ";" {
            SyntaxKind::Semi
        } else if w == "," {
            SyntaxKind::Comma
        } else if w.starts_with('\\') {
            SyntaxKind::EscapedIdent
        } else {
            SyntaxKind::Ident
        };
        match w.as_str() {
            "(" => p.push(w, SyntaxKind::LParen, parent),
            ")" => p.push(w, SyntaxKind::RParen, parent),
            "{" => p.push(w, SyntaxKind::LBrace, SyntaxKind::StructType),
            "}" => p.push(w, SyntaxKind::RBrace, SyntaxKind::StructType),
            _ => p.push(w, kind, parent),
        }
    }
}

fn is_function(k: SyntaxKind) -> bool {
    matches!(
        k,
        SyntaxKind::FunctionDecl | SyntaxKind::TaskDecl | SyntaxKind::LetDecl
    )
}

/// The simple names an item refers to.
fn names_in(n: &SyntaxNode) -> impl Iterator<Item = String> {
    n.descendants()
        .filter(|e| e.kind() == SyntaxKind::NameExpr)
        .filter_map(|e| ast::path_segments(&e).into_iter().next())
}

fn localparam(p: &mut Printer, name: &str, v: &Value, ty: &Ty, types: &Types) {
    let (t, u) = type_text(ty, types);
    let text = format!(
        "localparam {t} {} {u} = {} ;",
        ident(name),
        typed_value(v, ty, types)
    );
    push_text(p, &text, SyntaxKind::ParamDecl);
}

fn signals(
    p: &mut Printer,
    inst: &Instance,
    types: &Types,
    initial: &mut HashMap<String, Vec<Tok>>,
) {
    for s in &inst.signals {
        if inst.port(&s.name).is_some() {
            continue;
        }
        let (t, u) = type_text(&s.ty, &types.around(&s.name));
        let net = if s.kind == SignalKind::Net {
            "wire "
        } else {
            ""
        };
        push_text(
            p,
            &format!("{net}{t} {} {u}", ident(&s.name)),
            SyntaxKind::DataDecl,
        );
        p.toks.extend(initial.remove(&s.name).unwrap_or_default());
        p.push(";", SyntaxKind::Semi, SyntaxKind::DataDecl);
    }
}

fn param_decls(p: &mut Printer, params: Vec<&Param>, types: &Types) {
    for param in params {
        match &param.value {
            ParamValue::Type(t) => {
                let text = format!(
                    "localparam type {} = {} ;",
                    ident(&param.name),
                    type_text(t, types).0
                );
                push_text(p, &text, SyntaxKind::ParamDecl);
            }
            ParamValue::Value(v, t) => localparam(p, &param.name, v, t, types),
            _ => {}
        }
    }
}

fn known_names<'a>(design: &'a Design, lib: &'a Library, id: InstanceId) -> Known<'a> {
    let inst = &design[id];
    let mut known = Known::new(design, lib, id);
    for item in items(inst).iter().filter(|i| !i.scope.is_empty()) {
        if let Some(node) = item.node(lib) {
            let labels = labels(&node).map(|l| format!("{}.{l}", item.scope));
            known.declared.extend(labels);
        }
    }
    for item in block_decls(inst) {
        let Some(node) = item.node(lib) else {
            continue;
        };
        let full = |n: String| format!("{}.{n}", item.scope);
        let constants =
            node.kind() == SyntaxKind::ParamDecl && !ast::has_token(&node, SyntaxKind::KwType);
        if constants {
            for name in
                ast::children(&node, SyntaxKind::ParamAssign).filter_map(|a| ast::name_of(&a))
            {
                let Some((_, v, t)) = item.consts.iter().find(|(k, ..)| *k == name) else {
                    continue;
                };
                let ty = match (t, v) {
                    (Some(t), _) => Ty::clone(t),
                    (None, Value::Logic(v)) => Ty::logic(v.width(), v.is_signed()),
                    (None, Value::Real(_)) => Ty::simple(Base::Real, 64, true),
                    (None, _) => Ty::simple(Base::String, 0, false),
                };
                known.constants.insert(full(name), (v.clone(), ty));
            }
            continue;
        }
        let declares = |k| matches!(k, SyntaxKind::ParamAssign | SyntaxKind::Enumerator);
        let names = std::iter::once(node.clone())
            .chain(
                node.descendants()
                    .filter(|n| declares(n.kind()) && !is_function(node.kind())),
            )
            .filter_map(|n| ast::name_of(&n));
        known.declared.extend(names.map(full));
    }
    known
}

enum BlockDecl {
    Text(Vec<Tok>),
    Constant(String),
}

/// What the generate blocks of a module declare besides signals.
#[derive(Default)]
struct BlockDecls {
    types: Vec<BlockDecl>,
    functions: Vec<Tok>,
}

fn block_decls_text(inst: &Instance, lib: &Library, known: &Known, types: &Types) -> BlockDecls {
    let mut out = BlockDecls::default();
    for item in block_decls(inst) {
        let Some(node) = item.node(lib) else {
            continue;
        };
        if node.kind() == SyntaxKind::ParamDecl && !ast::has_token(&node, SyntaxKind::KwType) {
            for a in ast::children(&node, SyntaxKind::ParamAssign) {
                let name = ast::name_of(&a).unwrap_or_default();
                out.types
                    .push(BlockDecl::Constant(format!("{}.{name}", item.scope)));
            }
            continue;
        }
        let rename = ItemNames::new(known, item, &node, types);
        let mut sub = Printer::new(Some(&rename));
        sub.node(&node);
        if is_function(node.kind()) {
            out.functions.extend(sub.toks);
        } else {
            out.types.push(BlockDecl::Text(sub.toks));
        }
    }
    out
}

#[derive(Default)]
struct Body {
    /// Assignments, procedural blocks and instances.
    toks: Vec<Tok>,
    /// `= value` of the variables declared with one.
    initial: HashMap<String, Vec<Tok>>,
}

fn is_primitive(lib: &Library, name: &str) -> bool {
    lib.find(name).is_some_and(|d| d.kind == DefKind::Primitive)
}

/// Names of the primitives that the modules of `specs` instantiate.
fn primitives(design: &Design, lib: &Library, specs: &[Spec]) -> HashSet<String> {
    let mut used = HashSet::new();
    for spec in specs {
        for node in items(&design[spec.inst]).iter().filter_map(|i| i.node(lib)) {
            let name = ast::child(&node, SyntaxKind::TypeName)
                .filter(|_| node.kind() == SyntaxKind::Instantiation)
                .and_then(|t| ast::path_segments(&t).pop());
            used.extend(name);
        }
    }
    used
}

fn body(
    design: &Design,
    lib: &Library,
    inst: &Instance,
    names: &HashMap<InstanceId, String>,
    known: &Known,
    types: &Types,
) -> Body {
    let mut out = Body::default();
    for item in items(inst) {
        let Some(node) = item.node(lib) else {
            continue;
        };
        if node.kind() == SyntaxKind::Instantiation {
            for h in ast::children(&node, SyntaxKind::HierInstance) {
                let child = known.child(&item.scope, &h);
                let type_name = child
                    .map(|c| names.get(&c).unwrap_or(&design[c].definition).clone())
                    .or_else(|| ast::child(&node, SyntaxKind::TypeName).map(|t| ast::text(&t)))
                    .unwrap_or_default();
                let mut rename = ItemNames::new(known, item, &h, types);
                if let Some(c) = child {
                    rename.ports = design[c].ports.iter().map(|p| p.name.clone()).collect();
                }
                let mut sub = Printer::new(Some(&rename));
                sub.push(
                    ident(&type_name),
                    ident_kind(&ident(&type_name)),
                    SyntaxKind::TypeName,
                );
                if is_primitive(lib, &type_name) {
                    let delay = |n: &SyntaxNode| {
                        !matches!(n.kind(), SyntaxKind::TypeName | SyntaxKind::HierInstance)
                    };
                    node.children().filter(delay).for_each(|d| sub.node(&d));
                }
                sub.node(&h);
                sub.push(";", SyntaxKind::Semi, SyntaxKind::Instantiation);
                out.toks.extend(sub.toks);
            }
            continue;
        }
        let rename = ItemNames::new(known, item, &node, types);
        let mut sub = Printer::new(Some(&rename));
        match node.kind() {
            SyntaxKind::Declarator | SyntaxKind::AnsiPort => {
                let net = node
                    .parent()
                    .is_some_and(|p| p.kind() == SyntaxKind::NetDecl);
                let name = ast::name_of(&node).unwrap_or_default();
                let target = rename.object(&name).unwrap_or(name);
                let value = ast::exprs(&node).into_iter().last();
                // Parameters are declared after the ports.
                let closed = |e: &SyntaxNode| names_in(e).next().is_none();
                if let Some(e) = value.as_ref().filter(|_| !net) {
                    if inst.port(&target).is_none() || closed(e) {
                        sub.push("=", SyntaxKind::Eq, SyntaxKind::AssignItem);
                        sub.expr(e, 0);
                        out.initial.insert(target, sub.toks);
                        continue;
                    }
                }
                let pulled = pull(&node).filter(|_| value.is_none());
                match net {
                    true => {
                        sub.push("assign", SyntaxKind::KwAssign, SyntaxKind::ContinuousAssign);
                        if pulled.is_some() {
                            push_text(&mut sub, "( pull0 , pull1 )", SyntaxKind::Strength);
                        }
                    }
                    false => sub.push(
                        "initial",
                        SyntaxKind::KwInitial,
                        SyntaxKind::InitialConstruct,
                    ),
                }
                sub.push(
                    ident(&target),
                    ident_kind(&ident(&target)),
                    SyntaxKind::NameExpr,
                );
                sub.push("=", SyntaxKind::Eq, SyntaxKind::AssignItem);
                if let Some(e) = value {
                    sub.expr(&e, 0);
                } else {
                    let level = supply(&node).or(pulled).unwrap_or_default();
                    let text = if level { "'1" } else { "'0" };
                    sub.push(text, SyntaxKind::UnbasedUnsized, SyntaxKind::LiteralExpr);
                }
                sub.push(";", SyntaxKind::Semi, SyntaxKind::ContinuousAssign);
            }
            _ => sub.node(&node),
        }
        out.toks.extend(sub.toks);
    }
    out
}

fn module(
    p: &mut Printer,
    design: &Design,
    lib: &Library,
    spec: &Spec,
    names: &HashMap<InstanceId, String>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let inst = &design[spec.inst];
    let def = inst.definition.as_str();
    let decl = lib.find(def).map(|d| d.node.clone());
    let mut known = known_names(design, lib, spec.inst);
    for &c in &inst.children {
        let child = &design[c];
        if let Some(rel) = child
            .path
            .strip_prefix(&inst.path)
            .and_then(|r| r.strip_prefix('.'))
        {
            known.children.insert(rel.to_string(), c);
        }
    }
    let module_types = module_types(decl.as_ref(), &inst.params);
    let types = Types::new(def, &module_types, &known.declared);
    unsupported::connections(design, lib, inst, &types, diagnostics);
    unsupported::copies(design, lib, inst, &types, diagnostics);
    unsupported::enum_methods(lib, inst, &known, &types, diagnostics);
    let mut body = body(design, lib, inst, names, &known, &types);
    let blocks = block_decls_text(inst, lib, &known, &types);
    let (open, close) = if inst.kind == InstanceKind::Interface {
        (SyntaxKind::KwInterface, SyntaxKind::KwEndinterface)
    } else {
        (SyntaxKind::KwModule, SyntaxKind::KwEndmodule)
    };
    p.push(
        if open == SyntaxKind::KwModule {
            "module"
        } else {
            "interface"
        },
        open,
        SyntaxKind::ModuleDecl,
    );
    p.push(
        ident(&spec.name),
        ident_kind(&ident(&spec.name)),
        SyntaxKind::Name,
    );
    p.push("(", SyntaxKind::LParen, SyntaxKind::PortList);
    for (i, port) in inst.ports.iter().enumerate() {
        if i > 0 {
            p.push(",", SyntaxKind::Comma, SyntaxKind::PortList);
        }
        let name = ident(&port.name);
        let decl = match (&port.ty, port.direction) {
            (_, Direction::Interface) | (None, _) => format!("interface {name}"),
            (Some(ty), dir) => {
                let (t, u) = type_text(ty, &types);
                let net = inst
                    .signal(&port.name)
                    .is_some_and(|s| s.kind == SignalKind::Net && dir == Direction::Out);
                let d = dir.as_str();
                let w = if net { " wire" } else { "" };
                let default = port_default(inst, &port.name)
                    .map(|v| format!(" = {}", typed_value(&Value::Logic(v.clone()), ty, &types)))
                    .unwrap_or_default();
                format!("{d}{w} {t} {name} {u}{default}")
            }
        };
        push_text(p, &decl, SyntaxKind::AnsiPort);
        p.toks
            .extend(body.initial.remove(&port.name).unwrap_or_default());
    }
    p.push(")", SyntaxKind::RParen, SyntaxKind::PortList);
    p.push(";", SyntaxKind::Semi, SyntaxKind::ModuleDecl);
    // Source order: types use parameters and parameters use types.
    let mut params: Vec<&Param> = inst.params.iter().collect();
    let mut after_signals = Vec::new();
    for c in decl.iter().flat_map(|d| d.children()) {
        if is_function(c.kind()) && names_in(&c).any(|n| known.objects.contains(&n)) {
            after_signals.push(c);
        } else if matches!(
            c.kind(),
            SyntaxKind::ImportDecl
                | SyntaxKind::TypedefDecl
                | SyntaxKind::FunctionDecl
                | SyntaxKind::TaskDecl
                | SyntaxKind::LetDecl
        ) {
            p.node(&c);
        } else if matches!(c.kind(), SyntaxKind::ParamDecl | SyntaxKind::ParamPortList) {
            let spans: HashSet<Span> = c.descendants().filter_map(|n| lib.span(&n)).collect();
            let (here, rest) = params.into_iter().partition(|q| spans.contains(&q.span));
            params = rest;
            param_decls(p, here, &types);
        }
    }
    param_decls(p, params, &types);
    let mut members = HashSet::new();
    let port_types = inst.ports.iter().filter_map(|q| q.ty.as_ref());
    let own_signals = inst.signals.iter().filter(|s| !s.name.contains('.'));
    for ty in port_types.chain(own_signals.map(|s| &s.ty)) {
        if !unnamed_enum(ty) {
            continue;
        }
        for (n, v) in ty.enum_values.iter() {
            if members.insert(n) {
                let ty = Ty::logic(v.width(), v.is_signed());
                localparam(p, n, &Value::Logic(v.clone()), &ty, &types);
            }
        }
    }
    let used = known.used.borrow();
    for d in blocks.types {
        match d {
            BlockDecl::Text(toks) => p.toks.extend(toks),
            BlockDecl::Constant(name) => {
                if let Some((v, t)) = known.constants.get(&name).filter(|_| used.contains(&name)) {
                    localparam(p, &name, v, t, &types.around(&name));
                }
            }
        }
    }
    signals(p, inst, &types, &mut body.initial);
    for f in &after_signals {
        p.node(f);
    }
    p.toks.extend(blocks.functions);
    for m in &inst.modports {
        let members: Vec<String> = m
            .members
            .iter()
            .map(|(n, d)| {
                let d = match d {
                    Direction::In => "input",
                    Direction::Out => "output",
                    Direction::Ref => "ref",
                    _ => "inout",
                };
                format!("{d} {}", ident(n))
            })
            .collect();
        push_text(
            p,
            &format!("modport {} (", ident(&m.name)),
            SyntaxKind::ModportDecl,
        );
        for (i, mem) in members.iter().enumerate() {
            if i > 0 {
                p.push(",", SyntaxKind::Comma, SyntaxKind::ModportItem);
            }
            push_text(p, mem, SyntaxKind::ModportPort);
        }
        p.push(")", SyntaxKind::RParen, SyntaxKind::ModportItem);
        p.push(";", SyntaxKind::Semi, SyntaxKind::ModportDecl);
    }
    p.toks.extend(body.toks);
    p.push(
        if close == SyntaxKind::KwEndmodule {
            "endmodule"
        } else {
            "endinterface"
        },
        close,
        SyntaxKind::ModuleDecl,
    );
}

/// Verilog output and what it could not represent.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Verilog {
    /// The text.
    pub text: String,
    /// `E-EMIT-UNSUPPORTED` for each construct written without its type.
    pub diagnostics: Vec<Diagnostic>,
}

/// Verilog for the elaborated design: compilation-unit declarations and
/// packages as written, then one module per specialization with
/// parameters fixed as localparams, generate blocks flattened (their
/// signals and instances named by escaped hierarchical names) and
/// instances pointing at the specialized modules.
///
/// What this cannot represent is written as close as it can be and reported.
pub fn emit_elaborated(design: &Design, lib: &Library) -> Verilog {
    ast::with_stack(lib, |lib| elaborated(design, lib))
}

fn elaborated(design: &Design, lib: &Library) -> Verilog {
    let mut p = Printer::new(None);
    for item in lib.unit_items() {
        p.node(&item);
    }
    for d in lib
        .definitions
        .iter()
        .filter(|d| d.kind == DefKind::Package)
    {
        p.node(&d.node);
    }
    let (specs, names) = specializations(design);
    let used = primitives(design, lib, &specs);
    for d in lib.definitions.iter() {
        if d.kind == DefKind::Primitive && used.contains(&d.name) {
            p.node(&d.node);
        }
    }
    let mut diagnostics = Vec::new();
    for spec in &specs {
        module(&mut p, design, lib, spec, &names, &mut diagnostics);
    }
    let mut seen = HashSet::new();
    diagnostics.retain(|d| seen.insert((d.span, d.message.clone())));
    Verilog {
        text: layout(&p.toks),
        diagnostics,
    }
}
