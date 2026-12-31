// SPDX-License-Identifier: Apache-2.0
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::rc::Rc;

use verilox_syntax::SyntaxNode;

use crate::ir::SignalId;
use crate::ty::{Ty, Value};
use crate::{Direction, InstanceId};

/// Index of a frame in the elaborator's frame arena.
pub(crate) type FrameId = usize;

/// A map by name. Lookups dominate elaboration, so it hashes faster than
/// the standard map.
pub(crate) type Names<T> = HashMap<String, T, BuildHasherDefault<NameHasher>>;

pub(crate) struct NameHasher(u64);

impl Default for NameHasher {
    fn default() -> NameHasher {
        NameHasher(0x243f_6a88_85a3_08d3)
    }
}

impl NameHasher {
    fn mix(&mut self, word: u64) {
        let p = u128::from(self.0 ^ word) * 0x9e37_79b9_7f4a_7c15;
        self.0 = p as u64 ^ (p >> 64) as u64;
    }
}

impl Hasher for NameHasher {
    fn write(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(8) {
            let mut word = [0; 8];
            word[..chunk.len()].copy_from_slice(chunk);
            self.mix(u64::from_le_bytes(word));
        }
    }

    fn write_u8(&mut self, byte: u8) {
        self.mix(byte.into());
    }

    fn finish(&self) -> u64 {
        self.0
    }
}

/// A named thing visible in a scope.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Sym {
    /// Parameter, localparam, genvar, enum constant, or constant function local.
    /// The constants of one enum share its type.
    Const {
        value: Rc<Value>,
        ty: Rc<Ty>,
    },
    Type(Rc<Ty>),
    /// Function with the frames of the scope that declares it.
    Func {
        node: SyntaxNode,
        frames: Vec<FrameId>,
    },
    /// Task with the frames of the scope that declares it.
    Task {
        node: SyntaxNode,
        frames: Vec<FrameId>,
    },
    /// Net or variable; `id` is `None` for procedural locals.
    Signal {
        ty: Rc<Ty>,
        id: Option<SignalId>,
    },
    Instance(InstanceId),
    InstArray(Elements),
    /// Interface port bound to an interface instance and optional modport.
    IfacePort {
        iface: Option<InstanceId>,
        modport: Option<String>,
    },
    /// Array of interface ports.
    IfaceArray {
        elements: Elements,
        modport: Option<String>,
    },
    /// Named generate block and its frame.
    GenBlock(FrameId),
    /// Generate loop: one block per index.
    GenArray(Rc<Vec<(i64, FrameId, String)>>),
    /// Modport with the expressions of its `.name(expression)` ports.
    Modport(Rc<Vec<PortExpr>>),
}

/// The indexes of the elements of an array of instances, shared because
/// each lookup of the array copies its symbol.
pub(crate) type Elements = Rc<Vec<(Vec<i64>, InstanceId)>>;

/// A modport port and the expression it stands for, if any (LRM 25.5.4).
pub(crate) type PortExpr = (String, Option<SyntaxNode>);
impl Sym {
    pub fn constant(value: Value, ty: impl Into<Rc<Ty>>) -> Sym {
        Sym::Const {
            value: Rc::new(value),
            ty: ty.into(),
        }
    }
}

/// One lexical scope.
#[derive(Clone, Debug, Default)]
pub(crate) struct Frame {
    pub names: Names<Sym>,
    pub wildcard: Vec<String>,
    /// The names that an import of one name brought here, with the scopes that
    /// declare them.
    pub imported: Vec<(String, FrameId)>,
    /// The locals that are automatic variables.
    pub automatic: Vec<String>,
    /// The locals that share their name with one of a block before this one,
    /// and their number.
    numbers: Vec<(String, u32)>,
}

/// Where name lookup starts: arena frames, innermost last, then constant
/// function locals, which shadow them.
#[derive(Clone, Debug, Default)]
pub(crate) struct Env {
    pub frames: Vec<FrameId>,
    pub locals: Vec<Frame>,
    /// Generate scope segments, such as `["g[0]", "even"]`.
    pub scope: Vec<String>,
    /// Prefix of typedef names declared here: `p::`, `top.`, or empty.
    pub type_prefix: String,
    /// Prefix of the locals of an expanded function or task, or empty.
    pub prefix: String,
    /// Arguments of the `let` being expanded.
    pub lets: Rc<Vec<LetArg>>,
    /// The `let` declarations and default arguments that the text read here
    /// comes from, which it must not use again.
    pub open: Rc<Vec<SyntaxNode>>,
    /// Iterators of the `with` clauses being evaluated, innermost last.
    pub items: Rc<Vec<ItemArg>>,
    /// Modport port expressions this one is part of.
    pub port_exprs: usize,
}

/// The iterator of an array method's `with` clause, bound to one element
/// (LRM 7.12.4).
#[derive(Clone, Debug)]
pub(crate) struct ItemArg {
    pub name: String,
    /// The element type.
    pub ty: Ty,
    /// What `item.index` is.
    pub index: i64,
    /// The element's value, when it is constant.
    pub value: Option<verilox_const::LogicVec>,
    /// The element as lowered.
    pub expr: Option<crate::ir::Expr>,
}

/// A use of a `with` clause iterator: the element or its index.
pub(crate) enum ItemUse {
    Elem(Box<ItemArg>),
    Index(i64),
}

/// The iterator `e` names, when it is `item` or `item.index` of a `with`
/// clause being evaluated.
pub(crate) fn item_use(env: &Env, e: &SyntaxNode) -> Option<ItemUse> {
    use verilox_hir::internal as ast;
    use verilox_syntax::SyntaxKind;
    if env.items.is_empty() {
        return None;
    }
    let find = |n: &SyntaxNode| match ast::path_segments(n).as_slice() {
        [name] if n.kind() == SyntaxKind::NameExpr => env
            .items
            .iter()
            .rev()
            .find(|a| &a.name == name)
            .cloned()
            .map(Box::new),
        _ => None,
    };
    match e.kind() {
        SyntaxKind::NameExpr => find(e).map(ItemUse::Elem),
        SyntaxKind::MemberExpr if ast::name_of(e).as_deref() == Some("index") => {
            let base = ast::first_expr(e)?;
            find(&base).map(|a| ItemUse::Index(a.index))
        }
        _ => None,
    }
}

/// A formal of a `let`: it stands for the actual expression, read where the
/// call is (LRM 11.12).
#[derive(Clone, Debug)]
pub(crate) struct LetArg {
    pub name: String,
    pub actual: SyntaxNode,
    pub env: Env,
    /// The type of a typed formal, which the actual is cast to.
    pub ty: Option<crate::ty::Ty>,
}

impl Env {
    /// Whether every name means the same in both. Those with locals are never.
    pub fn is_same(&self, other: &Env) -> bool {
        self.frames == other.frames
            && self.scope == other.scope
            && self.type_prefix == other.type_prefix
            && self.prefix == other.prefix
            && self.port_exprs == other.port_exprs
            && self.locals.is_empty()
            && other.locals.is_empty()
            && Rc::ptr_eq(&self.lets, &other.lets)
            && Rc::ptr_eq(&self.open, &other.open)
            && Rc::ptr_eq(&self.items, &other.items)
    }

    /// Where the text of `node`, declared in `frames` and used here, is read.
    pub fn inside(&self, frames: &[FrameId], node: &SyntaxNode) -> Env {
        let open = self.open.iter().chain([node]).cloned().collect();
        Env {
            frames: frames.to_vec(),
            open: Rc::new(open),
            ..Env::default()
        }
    }

    /// Relative name of `name` declared in the current generate scope.
    pub fn qualify(&self, name: &str) -> String {
        if self.scope.is_empty() {
            name.to_string()
        } else {
            format!("{}.{name}", self.scope.join("."))
        }
    }

    pub fn scope_name(&self) -> String {
        self.scope.join(".")
    }

    /// Name of the procedural local `name` in the IR, numbered when a block
    /// around its own or before it has another local of that name.
    pub fn local_name(&self, name: &str) -> String {
        let local = |f: &&Frame| matches!(f.names.get(name), Some(Sym::Signal { id: None, .. }));
        let mut out = match self.locals.iter().filter(local).count() {
            0 | 1 => format!("{}{name}", self.prefix),
            n => format!("{}{name}#{n}", self.prefix),
        };
        let numbers = self.locals.iter().rfind(local).map(|f| &f.numbers);
        if let Some((_, n)) = numbers.into_iter().flatten().find(|(n, _)| n == name) {
            out += &format!("##{n}");
        }
        out
    }

    /// Whether `name` is a local variable that is automatic.
    pub fn is_automatic(&self, name: &str) -> bool {
        let frame = self.locals.iter().rfind(|f| f.names.contains_key(name));
        frame.is_some_and(|f| f.automatic.iter().any(|n| n == name))
    }

    /// Gives the local `name` of the innermost block a number, 1 for the
    /// first one of that name.
    pub fn renumber(&mut self, name: &str, number: u32) {
        if let Some(f) = self.locals.last_mut().filter(|_| number > 1) {
            f.numbers.push((name.to_string(), number));
        }
    }
}

/// A modport with its members.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Modport {
    /// Modport name.
    pub name: String,
    /// Members with their directions.
    pub members: Vec<(String, Direction)>,
}
