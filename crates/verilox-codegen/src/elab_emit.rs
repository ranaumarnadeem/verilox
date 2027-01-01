// SPDX-License-Identifier: Apache-2.0
use std::collections::{HashMap, HashSet};

use verilox_diag::Diagnostic;
use verilox_elab::internal::{
    bits, block_decls, block_path, elem_name, interface_ports, is_element_signed, is_packed, items,
    member_default, name_dims, open_input, parts, port_default, position, pull, same_contents,
    supply, wired, Item,
};
use verilox_elab::{
    Attribute, Base, Design, Direction, Instance, InstanceId, InstanceKind, Param, ParamValue,
    Port, Signal, SignalKind, Ty, Value,
};
use verilox_hir::internal as ast;
use verilox_hir::{DefKind, Library};
use verilox_span::Span;
use verilox_syntax::internal::SyntaxNodePtr;
use verilox_syntax::{KeywordVersion, SyntaxKind, SyntaxNode};

use crate::names::{candidates, labels, own_text, ItemNames, Known, Pulled, MARKS};
use crate::printer::{layout, layout_at, Printer, Tok};
use crate::rtlil::same_modules;
use crate::unsupported;

pub(crate) fn simple_name(n: &str) -> bool {
    let mut chars = n.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
        && SyntaxKind::keyword(n, KeywordVersion::default()).is_none()
}

/// The name as an identifier, escaped when it is not a simple one.
pub fn ident(n: &str) -> String {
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
        // LRM 5.7.2: neither has a literal.
        Value::Real(r) if r.is_nan() => "(0.0/0.0)".to_string(),
        Value::Real(r) if r.is_infinite() => format!("({:?}/0.0)", r.signum()),
        // An integer literal is limited to 32 bits.
        Value::Real(r) => format!("{r:?}"),
        // 2147483648 is not an `int`.
        Value::Logic(b) if v.as_i64() == Some(i32::MIN.into()) && b.width() == 32 => {
            "32'sh80000000".to_string()
        }
        other => other.display(),
    }
}

/// The value as an expression of type `ty`: an enum takes no plain number
/// (LRM 6.19.3), and an unpacked type takes a pattern.
pub(crate) fn typed_value(v: &Value, ty: &Ty, types: &Types) -> String {
    let cast = |v: &Value| {
        let name = types.name(ty.name.as_deref()?)?;
        let gap = if name.starts_with('\\') { " " } else { "" };
        Some(format!("{name}{gap}'({})", value_text(v)))
    };
    let Some(parts) = parts(v, ty) else {
        let named = cast(v).filter(|_| ty.base == Base::Enum);
        return named.unwrap_or_else(|| value_text(v));
    };
    // LRM 6.24.3: the bits cast to the array, when its elements are of an
    // enum type without a name here.
    let unnamed = |t: &Ty| t.base == Base::Enum && !types.names(t);
    let whole = ty.unpacked.len() == name_dims(ty);
    if whole && parts.iter().any(|(_, t)| unnamed(t)) {
        if let Some(text) = bits(v).and_then(|b| cast(&Value::Logic(b))) {
            return text;
        }
    }
    let parts: Vec<String> = parts
        .iter()
        .map(|(v, t)| typed_value(v, t, types))
        .collect();
    format!("'{{{}}}", parts.join(", "))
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
    marked: bool,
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
            marked: false,
        }
    }

    /// Whether `ty` is written by its name.
    pub(crate) fn names(&self, ty: &Ty) -> bool {
        let name = ty.name.as_deref().or(elem_name(ty).map(|e| e.0));
        name.is_some_and(|n| self.name(n).is_some())
    }

    /// Whether the text of `ty` keeps the sign of its elements, which only a
    /// type name or a structure gives them (LRM 7.4.1).
    pub(crate) fn keeps_signs(&self, ty: &Ty) -> bool {
        let structure = !ty.members.is_empty();
        let dims = ty.packed.len() + usize::from(!structure);
        self.names(ty)
            || (1..dims).all(|k| !is_element_signed(ty, k))
                && ty.members.iter().all(|m| self.keeps_signs(&m.ty))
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
            .map(|n| own_text(&n, self.marked))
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
        if is_element_signed(ty, ty.packed.len()) {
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
        let default = member_default(m)
            .map(|v| format!(" = {}", typed_value(v, &m.ty, types)))
            .unwrap_or_default();
        s.push_str(&format!(" {t} {}{u}{default} ;", ident(&m.name)));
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

/// Groups instances with the same contents and names one module per group:
/// the definition name when it has one group, otherwise the name with its
/// parameter values and those of the interfaces bound to its ports.
pub(crate) fn specializations(
    design: &Design,
    by_signal: bool,
) -> (Vec<Spec>, HashMap<InstanceId, String>) {
    let groups = match by_signal {
        true => same_modules(design),
        false => same_contents(design, false),
    };
    let mut keys: Vec<(InstanceId, InstanceId)> = Vec::new();
    let mut seen = HashSet::new();
    let mut written = HashSet::new();
    for id in with_contents(design) {
        let group = groups[position(id)];
        let around = design[id].parent.filter(|_| design.expanded);
        let used = around.is_none_or(|p| written.contains(&p));
        if design[id].kind != InstanceKind::Blackbox && used && seen.insert(group) {
            written.insert(id);
            keys.push((group, id));
        }
    }
    let mut per_def: HashMap<&str, usize> = HashMap::new();
    for (_, id) in &keys {
        *per_def.entry(design[*id].definition.as_str()).or_default() += 1;
    }
    let mut used = HashSet::new();
    let mut specs = Vec::new();
    let mut by_group: HashMap<InstanceId, String> = HashMap::new();
    for (group, id) in keys {
        let inst = &design[id];
        let mut base = inst.definition.clone();
        if per_def.get(inst.definition.as_str()).copied().unwrap_or(0) > 1 {
            let mut suffix = String::new();
            param_suffix(inst, &mut suffix);
            let mut last = None;
            for p in interface_ports(inst) {
                let bound = &design[p.interface];
                let this = Some((&p.port, groups[position(p.interface)]));
                if this == last {
                    continue;
                }
                for part in [&p.name(), &bound.definition].into_iter().chain(&p.modport) {
                    suffix.push('_');
                    suffix.extend(part.chars().map(word_char));
                }
                param_suffix(bound, &mut suffix);
                last = this;
            }
            if !suffix.is_empty() {
                base = format!("{base}_{suffix}");
            }
        }
        let mut name = base.clone();
        let mut n = 1;
        while name != inst.definition && per_def.contains_key(name.as_str())
            || !used.insert(name.clone())
        {
            n += 1;
            name = format!("{base}_{n}");
        }
        by_group.insert(group, name.clone());
        specs.push(Spec { name, inst: id });
    }
    let mut names = HashMap::new();
    for ((id, _), group) in design.instances().zip(&groups) {
        if let Some(n) = by_group.get(group) {
            names.insert(id, n.clone());
        }
    }
    (specs, names)
}

fn word_char(c: char) -> char {
    if c.is_ascii_alphanumeric() {
        c
    } else {
        '_'
    }
}

fn param_suffix(inst: &Instance, suffix: &mut String) {
    for p in inst.params.iter().filter(|p| !p.local) {
        suffix.push('_');
        suffix.push_str(&p.name);
        suffix.push('_');
        suffix.extend(p.value.display().chars().map(word_char));
    }
}

/// The parts of `text` between blanks, where a string literal is one part.
fn words(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let (mut quoted, mut escaped) = (false, false);
    let mut chars = text.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '\\' if quoted => {
                chars.next();
            }
            // An escaped identifier may contain a quote.
            '\\' => escaped = true,
            c if c == MARKS[0] => escaped = true,
            '"' if !escaped => quoted = !quoted,
            c if c.is_whitespace() && !quoted => {
                out.push(&text[start..i]);
                start = i + c.len_utf8();
                escaped = false;
            }
            _ => {}
        }
    }
    out.push(&text[start..]);
    out.retain(|w| !w.is_empty());
    out
}

fn push_text(p: &mut Printer, text: &str, parent: SyntaxKind) {
    for w in words(text) {
        let kind = if w == ";" {
            SyntaxKind::Semi
        } else if w == "," {
            SyntaxKind::Comma
        } else if w.starts_with('\\') {
            SyntaxKind::EscapedIdent
        } else {
            SyntaxKind::Ident
        };
        match w {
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
        own_text(name, types.marked),
        typed_value(v, ty, types)
    );
    push_text(p, &text, SyntaxKind::ParamDecl);
}

fn attributes(p: &mut Printer, list: &[Attribute]) {
    for (i, a) in list.iter().enumerate() {
        let (text, kind) = match i {
            0 => ("(*", SyntaxKind::AttrOpen),
            _ => (",", SyntaxKind::Comma),
        };
        p.push(text, kind, SyntaxKind::Attribute);
        let name = ident(&a.name);
        p.push(&name, ident_kind(&name), SyntaxKind::AttrSpec);
        if !is_set(&a.value) {
            p.push("=", SyntaxKind::Eq, SyntaxKind::AttrSpec);
            push_text(p, &value_text(&a.value), SyntaxKind::AttrSpec);
        }
    }
    if !list.is_empty() {
        p.push("*)", SyntaxKind::AttrClose, SyntaxKind::Attribute);
    }
}

/// Whether `v` is what an attribute without a value has (LRM 5.12).
pub(crate) fn is_set(v: &Value) -> bool {
    matches!(v, Value::Logic(v) if v.width() == 1 && !v.is_signed() && v.to_bool() == Some(true))
}

/// The attributes written before `node`, and `node`.
fn annotated(p: &mut Printer, node: &SyntaxNode) {
    for a in ast::attributes(node) {
        p.node(&a);
    }
    p.node(node);
}

fn net_type(inst: &Instance, s: &Signal) -> Option<&'static str> {
    match wired(inst, &s.name) {
        Some(true) => Some("wor"),
        Some(false) => Some("wand"),
        None => (s.kind == SignalKind::Net).then_some("wire"),
    }
}

fn signals(
    p: &mut Printer,
    inst: &Instance,
    types: &Types,
    initial: &mut HashMap<String, Vec<Tok>>,
) {
    for s in &inst.signals {
        if inst.port(&s.name).is_some() || block_path(s).is_some() {
            continue;
        }
        let (t, u) = type_text(&s.ty, &types.around(&s.name));
        attributes(p, &s.attributes);
        let net = net_type(inst, s).map_or(String::new(), |net| format!("{net} "));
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
                    own_text(&param.name, types.marked),
                    type_text(t, types).0
                );
                push_text(p, &text, SyntaxKind::ParamDecl);
            }
            ParamValue::Value(v, t) => localparam(p, &param.name, v, t, types),
            _ => {}
        }
    }
}

fn known_names<'a>(
    design: &'a Design,
    lib: &'a Library,
    id: InstanceId,
    modules: &'a HashMap<InstanceId, String>,
) -> Known<'a> {
    let inst = &design[id];
    let mut known = Known::new(design, lib, id, modules);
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

/// `#(...)` for a cell whose module is not in the design.
fn overrides(p: &mut Printer, params: &[Param], types: &Types) {
    let set = params.iter().filter(|q| !q.local).filter_map(|q| {
        let value = match &q.value {
            ParamValue::Value(v, ty) => typed_value(v, ty, types),
            ParamValue::Type(ty) => type_text(ty, types).0,
            _ => return None,
        };
        Some((q.name.as_str(), value))
    });
    for (i, (name, value)) in set.enumerate() {
        if i == 0 {
            p.push("#", SyntaxKind::Hash, SyntaxKind::ParamAssign);
            p.push("(", SyntaxKind::LParen, SyntaxKind::ParamAssign);
        } else {
            p.push(",", SyntaxKind::Comma, SyntaxKind::ParamAssign);
        }
        // `$1` stands for the first one given by position.
        if name.starts_with('$') {
            push_text(p, &value, SyntaxKind::ParamAssign);
            continue;
        }
        p.push(".", SyntaxKind::Dot, SyntaxKind::NamedArg);
        p.push(ident(name), ident_kind(&ident(name)), SyntaxKind::Name);
        p.push("(", SyntaxKind::LParen, SyntaxKind::NamedArg);
        push_text(p, &value, SyntaxKind::NamedArg);
        p.push(")", SyntaxKind::RParen, SyntaxKind::NamedArg);
    }
    if p.toks
        .last()
        .is_some_and(|t| t.parent != SyntaxKind::TypeName)
    {
        p.push(")", SyntaxKind::RParen, SyntaxKind::ParamAssign);
    }
}

#[derive(Default)]
struct Body {
    /// Assignments, procedural blocks and instances.
    items: Vec<BodyItem>,
    /// `= value` of the variables declared with one.
    initial: HashMap<String, Vec<Tok>>,
}

/// One item, or one instance of an instantiation.
struct BodyItem {
    /// Its number among the items of the module.
    number: usize,
    toks: Vec<Tok>,
    has_paths: bool,
    /// What it instantiates: the elements of an array.
    children: Vec<InstanceId>,
    values: Vec<PortValue>,
}

/// What a port of an instance is connected to.
pub struct PortValue {
    /// Name of the port, or its position from 0 for a cell that is not in the
    /// design.
    pub port: String,
    /// The expression.
    pub text: String,
    /// The type of the port and the unpacked dimensions after a name, unless
    /// the type has no name in the module.
    pub ty: Option<(String, String)>,
}

/// Whether the text of what a port is connected to is of use.
pub type Wanted<'a> = &'a dyn Fn(InstanceId, &str) -> bool;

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

fn body(source: &Source, wanted: Wanted) -> Body {
    let (design, lib, inst) = (source.design, source.lib, source.inst);
    let (names, known, types) = (source.names, source.known, &source.types);
    let mut out = Body::default();
    for (number, item) in items(inst).iter().enumerate() {
        let Some(node) = item.node(lib) else {
            continue;
        };
        known.has_paths.set(false);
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
                    rename.pulled = pulled_inputs(&design[c]);
                }
                let mut sub = Printer::new(Some(&rename));
                attributes(&mut sub, child.map_or(&[], |c| &design[c].attributes));
                sub.push(
                    ident(&type_name),
                    ident_kind(&ident(&type_name)),
                    SyntaxKind::TypeName,
                );
                if let Some(c) = child.filter(|&c| design[c].kind == InstanceKind::Blackbox) {
                    overrides(&mut sub, &design[c].params, types);
                }
                if is_primitive(lib, &type_name) {
                    let delay = |n: &SyntaxNode| {
                        !matches!(n.kind(), SyntaxKind::TypeName | SyntaxKind::HierInstance)
                    };
                    node.children().filter(delay).for_each(|d| sub.node(&d));
                }
                sub.node(&h);
                close_open_inputs(&mut sub, &h, &rename);
                sub.push(";", SyntaxKind::Semi, SyntaxKind::Instantiation);
                let children = match known.marked.is_some() {
                    true => known.created(&item.scope, &h),
                    false => Vec::new(),
                };
                let values = match children.as_slice() {
                    [c] => port_values(design, *c, &h, &rename, types, wanted),
                    _ => Vec::new(),
                };
                out.items.push(BodyItem {
                    number,
                    toks: sub.toks,
                    has_paths: known.has_paths.take(),
                    children,
                    values,
                });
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
                let own = known.own(&target);
                let value = ast::last_expr(&node);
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
                let pulled = pull(&node);
                let level = supply(&node).filter(|_| value.is_none()).or(pulled);
                if let Some(high) = level {
                    sub.push("assign", SyntaxKind::KwAssign, SyntaxKind::ContinuousAssign);
                    if pulled.is_some() {
                        push_text(&mut sub, "( pull0 , pull1 )", SyntaxKind::Strength);
                    }
                    sub.ident(own.clone(), SyntaxKind::NameExpr);
                    sub.push("=", SyntaxKind::Eq, SyntaxKind::AssignItem);
                    let text = if high { "'1" } else { "'0" };
                    sub.push(text, SyntaxKind::UnbasedUnsized, SyntaxKind::LiteralExpr);
                    sub.push(";", SyntaxKind::Semi, SyntaxKind::ContinuousAssign);
                }
                if let Some(e) = value {
                    if net {
                        sub.push("assign", SyntaxKind::KwAssign, SyntaxKind::ContinuousAssign);
                        let decl = node.parent().into_iter().flat_map(|d| d.children());
                        let is_kept =
                            |k| matches!(k, SyntaxKind::Strength | SyntaxKind::DelayControl);
                        decl.filter(|c| is_kept(c.kind()))
                            .for_each(|c| sub.node(&c));
                    } else {
                        sub.push(
                            "initial",
                            SyntaxKind::KwInitial,
                            SyntaxKind::InitialConstruct,
                        );
                    }
                    sub.ident(own, SyntaxKind::NameExpr);
                    sub.push("=", SyntaxKind::Eq, SyntaxKind::AssignItem);
                    sub.expr(&e, 0);
                    sub.push(";", SyntaxKind::Semi, SyntaxKind::ContinuousAssign);
                }
            }
            SyntaxKind::NonAnsiPort => {
                let (name, inner) = ast::listed_port(&node);
                let port = inst.port(&name).map(|p| p.direction);
                let (Some(x), Some(dir)) = (inner, port) else {
                    continue;
                };
                let own = |p: &mut Printer| p.ident(known.own(&name), SyntaxKind::NameExpr);
                if dir == Direction::InOut {
                    let width = inst.signal(&name).map_or(1, |s| s.ty.width());
                    sub.push("tran", SyntaxKind::KwTran, SyntaxKind::GateInstantiation);
                    if width > 1 {
                        let name = known.own(&format!("{name}$net"));
                        sub.ident(name, SyntaxKind::GateInstance);
                        let range = format!("[{}:0]", width - 1);
                        sub.push(range, SyntaxKind::LBracket, SyntaxKind::PackedDim);
                    }
                    sub.push("(", SyntaxKind::LParen, SyntaxKind::GateInstance);
                    own(&mut sub);
                    sub.push(",", SyntaxKind::Comma, SyntaxKind::GateInstance);
                    sub.expr(&x, 0);
                    sub.push(")", SyntaxKind::RParen, SyntaxKind::GateInstance);
                    sub.push(";", SyntaxKind::Semi, SyntaxKind::GateInstantiation);
                } else {
                    sub.push("assign", SyntaxKind::KwAssign, SyntaxKind::ContinuousAssign);
                    if dir == Direction::In {
                        sub.expr(&x, 0);
                        sub.push("=", SyntaxKind::Eq, SyntaxKind::AssignItem);
                        own(&mut sub);
                    } else {
                        own(&mut sub);
                        sub.push("=", SyntaxKind::Eq, SyntaxKind::AssignItem);
                        sub.expr(&x, 0);
                    }
                    sub.push(";", SyntaxKind::Semi, SyntaxKind::ContinuousAssign);
                }
            }
            // Yosys takes no attributes on these.
            SyntaxKind::ContinuousAssign => sub.node(&node),
            _ => annotated(&mut sub, &node),
        }
        out.items.push(BodyItem {
            number,
            toks: sub.toks,
            has_paths: known.has_paths.take(),
            children: Vec::new(),
            values: Vec::new(),
        });
    }
    out
}

/// What the ports of `child` that are `wanted` are connected to by `h`.
fn port_values(
    design: &Design,
    child: InstanceId,
    h: &SyntaxNode,
    names: &ItemNames,
    types: &Types,
    wanted: Wanted,
) -> Vec<PortValue> {
    let list = ast::child(h, SyntaxKind::ArgList);
    let args = list.iter().flat_map(|l| l.children()).enumerate();
    let known = design[child].kind != InstanceKind::Blackbox;
    let value = |(k, arg): (usize, SyntaxNode)| {
        let at = || match known {
            true => names.ports.get(k).cloned(),
            false => Some(k.to_string()),
        };
        let port = ast::name_of(&arg).or_else(at)?;
        let e = ast::first_expr(&arg).filter(|_| wanted(child, &port))?;
        let mut p = Printer::new(Some(names));
        p.expr(&e, 0);
        let ty = design[child].port(&port).and_then(|p| p.ty.as_ref());
        let unnamed = |ty: &Ty| {
            matches!(
                ty.base,
                Base::Enum | Base::Struct | Base::Union | Base::Other
            )
        };
        let ty = ty.filter(|ty| types.names(ty) || !unnamed(ty)).map(|ty| {
            let (t, u) = type_text(ty, types);
            (laid_out(&t), laid_out(&u))
        });
        Some(PortValue {
            port,
            text: line(&p.toks),
            ty,
        })
    };
    args.filter_map(value).collect()
}

fn line(toks: &[Tok]) -> String {
    layout(toks).trim_end().to_string()
}

/// The text of a type as it is written in a declaration.
fn laid_out(text: &str) -> String {
    let mut p = Printer::new(None);
    push_text(&mut p, text, SyntaxKind::DataDecl);
    line(&p.toks)
}

/// The input ports that have a value when they are open.
fn pulled_inputs(child: &Instance) -> HashMap<String, Pulled> {
    let pulled = |p: &Port| {
        let value = if open_input(child, p)? { "'1" } else { "'0" };
        let has_default = port_default(child, &p.name).is_some();
        Some((p.name.clone(), Pulled { value, has_default }))
    };
    child.ports.iter().filter_map(pulled).collect()
}

/// Adds the pulled inputs that the instance `h` does not mention to its
/// connections, whose closing parenthesis is the last token.
fn close_open_inputs(sub: &mut Printer, h: &SyntaxNode, names: &ItemNames) {
    if names.pulled.is_empty() {
        return;
    }
    let args: Vec<SyntaxNode> = ast::child(h, SyntaxKind::ArgList)
        .iter()
        .flat_map(|l| l.children())
        .collect();
    let named: HashSet<String> = args.iter().filter_map(ast::name_of).collect();
    let by_name = args.is_empty() || args.iter().any(|a| a.kind() != SyntaxKind::OrderedArg);
    let is_pulled = |p: &String| names.pulled.get(p).is_some_and(|p| !p.has_default);
    let missing: Vec<&String> = match by_name {
        true => {
            let open = names.ports.iter().filter(|p| !named.contains(*p));
            open.filter(|p| is_pulled(p)).collect()
        }
        false => {
            let end = names.ports.iter().rposition(is_pulled).map_or(0, |i| i + 1);
            names.ports.iter().take(end).skip(args.len()).collect()
        }
    };
    if missing.is_empty() {
        return;
    }
    let close = sub.toks.pop();
    for (i, port) in missing.into_iter().enumerate() {
        if i > 0 || !args.is_empty() {
            sub.push(",", SyntaxKind::Comma, SyntaxKind::ArgList);
        }
        let pulled = names.pulled.get(port).filter(|_| is_pulled(port));
        let value = pulled.map_or("", |p| p.value);
        let text = match by_name {
            true => format!(".{} ({value})", ident(port)),
            false => value.to_string(),
        };
        push_text(sub, &text, SyntaxKind::NamedArg);
    }
    sub.toks.extend(close);
}

/// What the text of a module is made from.
struct Source<'a> {
    design: &'a Design,
    lib: &'a Library,
    spec: &'a Spec,
    names: &'a HashMap<InstanceId, String>,
    inst: &'a Instance,
    decl: Option<&'a SyntaxNode>,
    known: &'a Known<'a>,
    types: Types<'a>,
}

fn with_source<R>(
    design: &Design,
    lib: &Library,
    spec: &Spec,
    names: &HashMap<InstanceId, String>,
    marked: bool,
    f: impl FnOnce(&Source) -> R,
) -> R {
    let inst = &design[spec.inst];
    let decl = lib.find(&inst.definition).map(|d| d.node.clone());
    let mut known = known_names(design, lib, spec.inst, names);
    for &c in &inst.children {
        if interface_ports(inst).iter().any(|p| p.interface == c) {
            continue;
        }
        let child = &design[c];
        if let Some(rel) = child
            .path
            .strip_prefix(&inst.path)
            .and_then(|r| r.strip_prefix('.'))
        {
            known.children.insert(rel.to_string(), c);
        }
    }
    known.marked = marked.then(|| declared_names(lib, inst, decl.as_ref()));
    let module_types = module_types(decl.as_ref(), &inst.params);
    let types = Types {
        marked,
        ..Types::new(&inst.definition, &module_types, &known.declared)
    };
    f(&Source {
        design,
        lib,
        spec,
        names,
        inst,
        decl: decl.as_ref(),
        known: &known,
        types,
    })
}

/// The names that a module declares outside generate blocks, without its
/// signals and the instances of modules.
fn declared_names(lib: &Library, inst: &Instance, decl: Option<&SyntaxNode>) -> HashSet<String> {
    let mut names: HashSet<String> = inst.params.iter().map(|p| p.name.clone()).collect();
    let mut todo: Vec<SyntaxNode> = decl.iter().flat_map(|d| d.children()).collect();
    while let Some(node) = todo.pop() {
        match node.kind() {
            SyntaxKind::GenerateRegion => todo.extend(node.children()),
            SyntaxKind::FunctionDecl | SyntaxKind::TaskDecl | SyntaxKind::LetDecl => {
                names.extend(ast::name_of(&node));
            }
            SyntaxKind::TypedefDecl
            | SyntaxKind::DataDecl
            | SyntaxKind::NetDecl
            | SyntaxKind::PortDecl
            | SyntaxKind::PortList
            | SyntaxKind::ParamDecl
            | SyntaxKind::ParamPortList => {
                let types = [SyntaxKind::TypedefDecl, SyntaxKind::Enumerator];
                let found = node.descendants().filter(|n| types.contains(&n.kind()));
                names.extend(found.filter_map(|n| ast::name_of(&n)));
            }
            _ => {}
        }
    }
    for item in items(inst).iter().filter(|i| i.scope.is_empty()) {
        let Some(node) = item.node(lib) else { continue };
        names.extend(labels(&node));
        let instances = [SyntaxKind::HierInstance, SyntaxKind::GateInstance];
        let found = node.children().filter(|n| instances.contains(&n.kind()));
        names.extend(found.filter_map(|n| ast::name_of(&n)));
    }
    names
}

impl Source<'_> {
    fn report(&self, diagnostics: &mut Vec<Diagnostic>) {
        let (design, lib, inst) = (self.design, self.lib, self.inst);
        let (known, types) = (self.known, &self.types);
        let declared = || declared_names(lib, inst, self.decl);
        unsupported::ports(inst, known, declared, diagnostics);
        unsupported::paths(lib, inst, known, diagnostics);
        unsupported::arrays(lib, inst, known, self.names, design, diagnostics);
        unsupported::connections(design, lib, inst, types, diagnostics);
        unsupported::copies(design, lib, inst, types, diagnostics);
        unsupported::enum_methods(lib, inst, known, types, diagnostics);
    }

    fn header(&self, p: &mut Printer, is_module: bool, initial: &mut HashMap<String, Vec<Tok>>) {
        let (design, inst, types) = (self.design, self.inst, &self.types);
        // Yosys takes no attributes on interfaces.
        if is_module {
            attributes(p, &inst.module_attributes);
        }
        let (word, open) = match is_module {
            true => ("module", SyntaxKind::KwModule),
            false => ("interface", SyntaxKind::KwInterface),
        };
        p.push(word, open, SyntaxKind::ModuleDecl);
        if self
            .decl
            .is_some_and(|d| ast::has_token(d, SyntaxKind::KwAutomatic))
        {
            p.push("automatic", SyntaxKind::KwAutomatic, SyntaxKind::ModuleDecl);
        }
        let name = ident(&self.spec.name);
        let kind = ident_kind(&name);
        p.push(name, kind, SyntaxKind::Name);
        p.push("(", SyntaxKind::LParen, SyntaxKind::PortList);
        for (i, port) in inst.ports.iter().enumerate() {
            if i > 0 {
                p.push(",", SyntaxKind::Comma, SyntaxKind::PortList);
            }
            let name = ident(&port.name);
            let decl = match (&port.ty, port.direction) {
                (_, Direction::Interface) | (None, _) => {
                    let mut elements = interface_ports(inst).iter().filter(|p| p.port == port.name);
                    match elements.next() {
                        Some(first) => {
                            let last = elements.next_back().unwrap_or(first);
                            let dims = first.index.iter().zip(&last.index);
                            let dims: String = dims.map(|(l, r)| format!("[{l}:{r}]")).collect();
                            let bound = self.names.get(&first.interface);
                            let ty = ident(bound.unwrap_or(&design[first.interface].definition));
                            let gap = if ty.starts_with('\\') { " " } else { "" };
                            let modport =
                                first.modport.iter().map(|m| format!("{gap}.{}", ident(m)));
                            format!("{ty}{} {name} {dims}", modport.collect::<String>())
                        }
                        None => format!("interface {name}"),
                    }
                }
                (Some(ty), dir) => {
                    let (t, u) = type_text(ty, types);
                    let net = inst.signal(&port.name).and_then(|s| net_type(inst, s));
                    let net = net.filter(|n| dir == Direction::Out || *n != "wire");
                    let w = net.map_or(String::new(), |net| format!(" {net}"));
                    let d = dir.as_str();
                    let default = port_default(inst, &port.name)
                        .map(|v| format!(" = {}", typed_value(&Value::Logic(v.clone()), ty, types)))
                        .unwrap_or_default();
                    format!("{d}{w} {t} {name} {u}{default}")
                }
            };
            attributes(p, &port.attributes);
            push_text(p, &decl, SyntaxKind::AnsiPort);
            p.toks
                .extend(initial.remove(&port.name).unwrap_or_default());
        }
        p.push(")", SyntaxKind::RParen, SyntaxKind::PortList);
        p.push(";", SyntaxKind::Semi, SyntaxKind::ModuleDecl);
    }

    /// Imports, types, parameters and functions. Gives the functions that read
    /// signals, which are declared before them.
    fn declarations(&self, p: &mut Printer, blocks: Vec<BlockDecl>) -> Vec<Tok> {
        let (inst, known, types) = (self.inst, self.known, &self.types);
        // Source order: types use parameters and parameters use types.
        let mut params: Vec<&Param> = inst.params.iter().collect();
        let (mut after_signals, mut imports) = (Vec::new(), Vec::new());
        let first = |path: &str| path.split(['.', '[']).next().unwrap_or(path).to_string();
        let mut read: HashSet<String> = known.objects.iter().map(|o| first(o)).collect();
        read.extend(known.objects.iter().cloned());
        let own = self.decl.map(|d| Item {
            node: SyntaxNodePtr::new(d),
            unit: 0,
            scope: String::new(),
            consts: Vec::new(),
        });
        let renamed = |own: &Item, c: &SyntaxNode| {
            let rename = ItemNames::new(known, own, c, types);
            let mut sub = Printer::new(Some(&rename));
            sub.node(c);
            sub.toks
        };
        for c in self.decl.iter().flat_map(|d| d.children()) {
            if let Some(own) = own.as_ref().filter(|_| is_function(c.kind())) {
                let toks = renamed(own, &c);
                if names_in(&c).any(|n| read.contains(&n)) {
                    after_signals.extend(toks);
                } else {
                    p.toks.extend(toks);
                }
            } else if matches!(c.kind(), SyntaxKind::ImportDecl | SyntaxKind::TypedefDecl) {
                match own.as_ref().filter(|_| known.marked.is_some()) {
                    Some(own) if c.kind() == SyntaxKind::ImportDecl => {
                        imports.extend(renamed(own, &c));
                    }
                    Some(own) => p.toks.extend(renamed(own, &c)),
                    None => p.node(&c),
                }
            } else if matches!(c.kind(), SyntaxKind::ParamDecl | SyntaxKind::ParamPortList) {
                let nodes = c.descendants();
                let spans: HashSet<Span> = nodes.filter_map(|n| self.lib.span(&n)).collect();
                let (here, rest) = params.into_iter().partition(|q| spans.contains(&q.span));
                params = rest;
                param_decls(p, here, types);
            }
        }
        param_decls(p, params, types);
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
                    localparam(p, n, &Value::Logic(v.clone()), &ty, types);
                }
            }
        }
        let used = known.used.borrow();
        for d in blocks {
            match d {
                BlockDecl::Text(toks) => p.toks.extend(toks),
                BlockDecl::Constant(name) => {
                    let value = known.constants.get(&name);
                    if let Some((v, t)) = value.filter(|_| used.contains(&name)) {
                        localparam(p, &name, v, t, &types.around(&name));
                    }
                }
            }
        }
        if known.needs_imports.get() {
            p.toks.splice(0..0, imports);
        }
        after_signals
    }

    fn module(&self, p: &mut Printer) {
        let (inst, types) = (self.inst, &self.types);
        let mut body = body(self, &|_, _| false);
        let blocks = block_decls_text(inst, self.lib, self.known, types);
        let is_module = inst.kind != InstanceKind::Interface;
        self.header(p, is_module, &mut body.initial);
        for d in self.decl.iter() {
            ast::children(d, SyntaxKind::TimeunitDecl).for_each(|u| p.node(&u));
        }
        let after_signals = self.declarations(p, blocks.types);
        signals(p, inst, types, &mut body.initial);
        p.toks.extend(after_signals);
        p.toks.extend(blocks.functions);
        for d in self.decl.iter() {
            ast::children(d, SyntaxKind::ModportDecl).for_each(|m| p.node(&m));
        }
        p.toks.extend(body.items.into_iter().flat_map(|i| i.toks));
        let (word, close) = match is_module {
            true => ("endmodule", SyntaxKind::KwEndmodule),
            false => ("endinterface", SyntaxKind::KwEndinterface),
        };
        p.push(word, close, SyntaxKind::ModuleDecl);
    }

    fn parts(&self, wanted: Wanted) -> Parts {
        let (inst, types) = (self.inst, &self.types);
        let mut body = body(self, wanted);
        let blocks = block_decls_text(inst, self.lib, self.known, types);
        let mut head = Printer::new(None);
        self.known.has_paths.set(false);
        let is_import = |i: &Item| {
            let node = i.node(self.lib);
            node.is_some_and(|n| n.kind() == SyntaxKind::ImportDecl)
        };
        if block_decls(inst).iter().any(is_import) {
            self.known.needs_imports.set(true);
        }
        let mut functions = self.declarations(&mut head, blocks.types);
        functions.extend(blocks.functions);
        let signal = |s: &Signal| {
            let types = types.around(&s.name);
            let (ty, dims) = type_text(&s.ty, &types);
            SignalText {
                is_named: types.names(&s.ty),
                ty: laid_out(&ty),
                dims: laid_out(&dims),
                initial: body.initial.remove(&s.name).map(|toks| line(&toks)),
            }
        };
        let signals = inst.signals.iter().map(signal).collect();
        let item = |i: BodyItem| ItemText {
            number: i.number,
            text: layout_at(&i.toks, 1),
            has_paths: i.has_paths,
            children: i.children,
            values: i.values,
        };
        Parts {
            head: layout_at(&head.toks, 1),
            functions: layout_at(&functions, 1),
            has_paths: self.known.has_paths.get(),
            has_imports: self.known.needs_imports.get(),
            outside: self.known.outside.borrow().iter().cloned().collect(),
            signals,
            items: body.items.into_iter().map(item).collect(),
        }
    }
}

/// A module of the elaborated Verilog in parts. The names of what the module
/// holds stand between [`MARKS`] in them.
pub struct Parts {
    /// Types, parameters and functions, after the imports that the text needs.
    pub head: String,
    /// Whether it needs any. Most names of a package have it in front.
    pub has_imports: bool,
    /// The names that something outside the module declares.
    pub outside: Vec<String>,
    /// Functions that are declared after the signals.
    pub functions: String,
    /// Whether one of these names something by a path.
    pub has_paths: bool,
    /// The signals, in the order of the instance.
    pub signals: Vec<SignalText>,
    /// The items, an instantiation of several instances as one for each.
    pub items: Vec<ItemText>,
}

/// The declaration of a signal.
pub struct SignalText {
    /// Whether the type is written by its name.
    pub is_named: bool,
    /// Type.
    pub ty: String,
    /// Unpacked dimensions.
    pub dims: String,
    /// `= value` of a variable.
    pub initial: Option<String>,
}

/// An item of a module.
pub struct ItemText {
    /// Its number in [`items`].
    pub number: usize,
    /// The item, on lines of its own.
    pub text: String,
    /// Whether it names something by a path.
    pub has_paths: bool,
    /// What it instantiates: the elements of an array, the leftmost first.
    pub children: Vec<InstanceId>,
    /// What the wanted ports of a single instance are connected to.
    pub values: Vec<PortValue>,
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
    let (specs, names) = specializations(design, false);
    shared(&mut p, design, lib, &specs);
    let mut diagnostics = Vec::new();
    let mut text = String::new();
    let mut timescale = None;
    for spec in &specs {
        let now = lib
            .find(&design[spec.inst].definition)
            .and_then(|d| d.timescale);
        if now != timescale {
            text.push_str(&layout(&std::mem::take(&mut p.toks)));
            text.push_str(&match now {
                Some((unit, precision)) => format!("`timescale {unit} / {precision}\n"),
                None => "`resetall\n".to_string(),
            });
            timescale = now;
        }
        with_source(design, lib, spec, &names, false, |source| {
            source.report(&mut diagnostics);
            source.module(&mut p);
        });
    }
    text.push_str(&layout(&p.toks));
    Verilog {
        text,
        diagnostics: distinct(diagnostics),
    }
}

/// What the modules of `specs` use from outside: compilation-unit
/// declarations, packages and primitives.
fn shared(p: &mut Printer, design: &Design, lib: &Library, specs: &[Spec]) {
    // In the order of the source, as they can use each other.
    let items: HashSet<SyntaxNode> = lib.unit_items().collect();
    let packages = lib.definitions.iter();
    let packages = packages.filter(|d| d.kind == DefKind::Package);
    let packages: HashSet<&SyntaxNode> = packages.map(|d| &d.node).collect();
    for node in lib.units.iter().flat_map(|u| u.root.children()) {
        if items.contains(&node) {
            p.node(&node);
        } else if packages.contains(&node) {
            annotated(p, &node);
        }
    }
    let used = primitives(design, lib, specs);
    for d in lib.definitions.iter() {
        if d.kind == DefKind::Primitive && used.contains(&d.name) {
            annotated(p, &d.node);
        }
    }
}

pub(crate) fn distinct(mut diagnostics: Vec<Diagnostic>) -> Vec<Diagnostic> {
    let mut seen = HashSet::new();
    diagnostics.retain(|d| seen.insert((d.span, d.message.clone())));
    diagnostics
}

/// The modules of the elaborated Verilog, each written on request.
pub struct Modules<'a> {
    design: &'a Design,
    lib: &'a Library,
    specs: Vec<Spec>,
    names: HashMap<InstanceId, String>,
}

impl<'a> Modules<'a> {
    /// The modules of `design`, elaborated from `lib`.
    pub fn new(design: &'a Design, lib: &'a Library) -> Modules<'a> {
        let (specs, names) = specializations(design, false);
        Modules {
            design,
            lib,
            specs,
            names,
        }
    }

    /// Names of the modules, each with an instance of it.
    pub fn list(&self) -> impl Iterator<Item = (&str, InstanceId)> {
        self.specs.iter().map(|s| (s.name.as_str(), s.inst))
    }

    /// The module that `id` is an instance of.
    pub fn name(&self, id: InstanceId) -> Option<&str> {
        self.names.get(&id).map(String::as_str)
    }

    /// What the modules use from outside.
    pub fn shared(&self) -> String {
        let mut p = Printer::new(None);
        shared(&mut p, self.design, self.lib, &self.specs);
        layout(&p.toks)
    }

    /// The module with this number in the list.
    pub fn text(&self, number: usize) -> Verilog {
        let mut p = Printer::new(None);
        let mut diagnostics = Vec::new();
        if let Some(spec) = self.specs.get(number) {
            with_source(self.design, self.lib, spec, &self.names, false, |source| {
                source.report(&mut diagnostics);
                source.module(&mut p);
            });
        }
        Verilog {
            text: layout(&p.toks),
            diagnostics: distinct(diagnostics),
        }
    }

    /// The same in parts, and what these cannot represent.
    pub fn parts(&self, number: usize, wanted: Wanted) -> Option<(Parts, Vec<Diagnostic>)> {
        let spec = self.specs.get(number)?;
        let mut diagnostics = Vec::new();
        let parts = with_source(self.design, self.lib, spec, &self.names, true, |source| {
            source.report(&mut diagnostics);
            source.parts(wanted)
        });
        Some((parts, distinct(diagnostics)))
    }
}

/// The value of a parameter where no type of a module is in reach.
pub fn param_text(value: &ParamValue) -> String {
    let none = HashSet::new();
    let types = Types::new("", &none, &none);
    match value {
        ParamValue::Value(v, ty) => typed_value(v, ty, &types),
        ParamValue::Type(ty) => type_text(ty, &types).0,
        _ => String::new(),
    }
}

/// The value of an attribute, `None` when it is written without one.
pub fn attribute_text(value: &Value) -> Option<String> {
    (!is_set(value)).then(|| value_text(value))
}
