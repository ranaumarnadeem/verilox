// SPDX-License-Identifier: Apache-2.0
use std::collections::{HashMap, HashSet};

use verilox_elab::internal::{items, port_default, supply, Item};
use verilox_elab::{
    Base, Design, Direction, InstanceId, InstanceKind, ParamValue, SignalKind, Ty, Value,
};
use verilox_hir::internal as ast;
use verilox_hir::{DefKind, Library};
use verilox_span::Span;
use verilox_syntax::{SyntaxKind, SyntaxNode};

use crate::printer::{layout, Printer, Rename};

fn simple_name(n: &str) -> bool {
    let mut chars = n.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

/// The name as an identifier, escaped when it is not a simple one.
fn ident(n: &str) -> String {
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

fn value_text(v: &Value) -> String {
    match v {
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(value_text).collect();
            format!("'{{{}}}", parts.join(", "))
        }
        other => other.display(),
    }
}

/// Source text of a type, and of its unpacked dimensions to write after
/// the declared name.
fn type_text(ty: &Ty, def: &str) -> (String, String) {
    let mut unpacked = String::new();
    for (l, r) in &ty.unpacked {
        unpacked.push_str(&format!("[{l}:{r}]"));
    }
    if let Some(n) = &ty.name {
        let local = n.strip_prefix(&format!("{def}.")).unwrap_or(n);
        let local = if local.contains("::") {
            local.to_string()
        } else {
            local.rsplit('.').next().unwrap_or(local).to_string()
        };
        return (local, unpacked);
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
        Base::Bit => "bit".to_string(),
        Base::Reg => "reg".to_string(),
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

struct ItemNames<'a> {
    known: &'a HashSet<String>,
    item: &'a Item,
}

impl ItemNames<'_> {
    /// Relative names to try for `name` seen in the item's scope,
    /// innermost scope first.
    fn candidates(&self, name: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut scope = self.item.scope.as_str();
        loop {
            if scope.is_empty() {
                out.push(name.to_string());
                return out;
            }
            out.push(format!("{scope}.{name}"));
            scope = match scope.rfind('.') {
                Some(i) => &scope[..i],
                None => "",
            };
        }
    }

    fn known(&self, rel: &str) -> bool {
        self.known.contains(rel)
    }

    fn chain(&self, e: &SyntaxNode) -> Option<String> {
        match e.kind() {
            SyntaxKind::NameExpr => {
                let segs = ast::path_segments(e);
                match segs.as_slice() {
                    [n] => Some(n.clone()),
                    _ => None,
                }
            }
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
                        self.item.consts.iter().find(|(k, _)| *k == n)?.1.as_i64()?
                    }
                    _ => return None,
                };
                Some(format!("{base}[{i}]"))
            }
            _ => None,
        }
    }
}

impl Rename for ItemNames<'_> {
    fn reference(&self, e: &SyntaxNode) -> Option<String> {
        if e.kind() == SyntaxKind::NameExpr {
            if let [n] = ast::path_segments(e).as_slice() {
                if let Some((_, v)) = self.item.consts.iter().find(|(k, _)| k == n) {
                    return Some(value_text(v));
                }
            }
        }
        if !matches!(
            e.kind(),
            SyntaxKind::NameExpr | SyntaxKind::MemberExpr | SyntaxKind::SelectExpr
        ) {
            return None;
        }
        let text = self.chain(e)?;
        let found = self.candidates(&text).into_iter().find(|c| self.known(c))?;
        if found == text && simple_name(&text) {
            return None;
        }
        Some(ident(&found))
    }

    fn declared(&self, name: &str, parent: SyntaxKind) -> Option<String> {
        if parent != SyntaxKind::HierInstance || self.item.scope.is_empty() {
            return None;
        }
        Some(ident(&format!("{}.{name}", self.item.scope)))
    }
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
        p.push(w, kind, parent);
    }
}

fn module(
    p: &mut Printer,
    design: &Design,
    lib: &Library,
    spec: &Spec,
    names: &HashMap<InstanceId, String>,
) {
    let inst = &design[spec.inst];
    let def = inst.definition.as_str();
    let mut known: HashSet<String> = inst.signals.iter().map(|s| s.name.clone()).collect();
    let mut child_at: HashMap<Span, InstanceId> = HashMap::new();
    for &c in &inst.children {
        let child = &design[c];
        if let Some(rel) = child
            .path
            .strip_prefix(&inst.path)
            .and_then(|r| r.strip_prefix('.'))
        {
            known.insert(rel.to_string());
        }
        child_at.entry(child.span).or_insert(c);
    }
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
                let (t, u) = type_text(ty, def);
                let net = inst
                    .signal(&port.name)
                    .is_some_and(|s| s.kind == SignalKind::Net && dir == Direction::Out);
                let d = match dir {
                    Direction::In => "input",
                    Direction::Out => "output",
                    Direction::InOut => "inout",
                    Direction::Ref => "ref",
                    Direction::Interface => "interface",
                };
                let w = if net { " wire" } else { "" };
                let default = port_default(inst, &port.name)
                    .map(|v| format!(" = {}", value_text(&Value::Logic(v.clone()))))
                    .unwrap_or_default();
                format!("{d}{w} {t} {name} {u}{default}")
            }
        };
        push_text(p, &decl, SyntaxKind::AnsiPort);
    }
    p.push(")", SyntaxKind::RParen, SyntaxKind::PortList);
    p.push(";", SyntaxKind::Semi, SyntaxKind::ModuleDecl);
    for param in &inst.params {
        let text = match &param.value {
            ParamValue::Type(t) => format!(
                "localparam type {} = {} ;",
                ident(&param.name),
                type_text(t, def).0
            ),
            ParamValue::Value(v, t) => {
                let (tt, u) = type_text(t, def);
                format!(
                    "localparam {tt} {} {u} = {} ;",
                    ident(&param.name),
                    value_text(v)
                )
            }
            _ => continue,
        };
        push_text(p, &text, SyntaxKind::ParamDecl);
    }
    if let Some(d) = lib.find(def) {
        for c in d.node.children() {
            if matches!(
                c.kind(),
                SyntaxKind::ImportDecl
                    | SyntaxKind::TypedefDecl
                    | SyntaxKind::FunctionDecl
                    | SyntaxKind::TaskDecl
            ) {
                p.node(&c);
            }
        }
    }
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
    for s in &inst.signals {
        if inst.port(&s.name).is_some() {
            continue;
        }
        let (t, u) = type_text(&s.ty, def);
        let net = if s.kind == SignalKind::Net {
            "wire "
        } else {
            ""
        };
        push_text(
            p,
            &format!("{net}{t} {} {u} ;", ident(&s.name)),
            SyntaxKind::DataDecl,
        );
    }
    for item in items(inst) {
        let Some(node) = item.node(lib) else {
            continue;
        };
        let rename = ItemNames {
            known: &known,
            item,
        };
        let mut sub = Printer::new(Some(&rename));
        match node.kind() {
            SyntaxKind::Instantiation => {
                for h in ast::children(&node, SyntaxKind::HierInstance) {
                    let span = lib.span(&h);
                    let child = span.and_then(|s| child_at.get(&s)).and_then(|c| {
                        names
                            .get(c)
                            .cloned()
                            .or_else(|| Some(design[*c].definition.clone()))
                    });
                    let type_name = child.unwrap_or_else(|| {
                        ast::child(&node, SyntaxKind::TypeName)
                            .map(|t| ast::text(&t))
                            .unwrap_or_default()
                    });
                    sub.push(
                        ident(&type_name),
                        ident_kind(&ident(&type_name)),
                        SyntaxKind::TypeName,
                    );
                    sub.node(&h);
                    sub.push(";", SyntaxKind::Semi, SyntaxKind::Instantiation);
                }
            }
            SyntaxKind::Declarator | SyntaxKind::AnsiPort => {
                let net = node
                    .parent()
                    .is_some_and(|p| p.kind() == SyntaxKind::NetDecl);
                match net {
                    true => sub.push("assign", SyntaxKind::KwAssign, SyntaxKind::ContinuousAssign),
                    false => sub.push(
                        "initial",
                        SyntaxKind::KwInitial,
                        SyntaxKind::InitialConstruct,
                    ),
                }
                let name = ast::name_of(&node).unwrap_or_default();
                let target = rename
                    .candidates(&name)
                    .into_iter()
                    .find(|c| rename.known(c))
                    .unwrap_or(name);
                sub.push(
                    ident(&target),
                    ident_kind(&ident(&target)),
                    SyntaxKind::NameExpr,
                );
                sub.push("=", SyntaxKind::Eq, SyntaxKind::AssignItem);
                if let Some(e) = ast::exprs(&node).into_iter().last() {
                    sub.expr(&e, 0);
                } else {
                    let level = supply(&node).unwrap_or_default();
                    let text = if level { "'1" } else { "'0" };
                    sub.push(text, SyntaxKind::UnbasedUnsized, SyntaxKind::LiteralExpr);
                }
                sub.push(";", SyntaxKind::Semi, SyntaxKind::ContinuousAssign);
            }
            _ => sub.node(&node),
        }
        p.toks.extend(sub.toks);
    }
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

/// Verilog for the elaborated design: compilation-unit declarations and
/// packages as written, then one module per specialization with
/// parameters fixed as localparams, generate blocks flattened (their
/// signals and instances named by escaped hierarchical names) and
/// instances pointing at the specialized modules.
pub fn emit_elaborated(design: &Design, lib: &Library) -> String {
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
    for spec in &specs {
        module(&mut p, design, lib, spec, &names);
    }
    layout(&p.toks)
}
