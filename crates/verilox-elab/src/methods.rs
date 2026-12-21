// SPDX-License-Identifier: Apache-2.0
use verilox_const::LogicVec;
use verilox_hir::internal as ast;
use verilox_span::Span;
use verilox_syntax::{SyntaxKind, SyntaxNode};

use crate::elab::Elab;
use crate::eval::{select_elem, Shape, INT};
use crate::ir::{BinaryOp, Expr, ExprKind};
use crate::lower::{flatten, isolate, resize_expr, slice_expr, with_sign};
use crate::scope::{Env, ItemArg};
use crate::ty::{Base, Ty, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Method {
    First,
    Last,
    Num,
    Next,
    Prev,
    Reduce(BinaryOp),
}

/// A call of an enum method (LRM 6.19.5) or an array reduction method
/// (LRM 7.12.3) on a fixed-size array.
pub(crate) struct MethodCall {
    pub method: Method,
    pub base: SyntaxNode,
    /// The enum type, or the type of the array.
    pub ty: Ty,
    pub arg: Option<SyntaxNode>,
    pub with: Option<With>,
}

/// The `with` clause of a reduction: the iterator name, the expression
/// and its type, which the result has (LRM 7.12.3).
pub(crate) struct With {
    pub name: String,
    pub expr: SyntaxNode,
    pub ty: Ty,
}

impl With {
    fn bind(&self, env: &Env, item: ItemArg) -> Env {
        let mut items = env.items.as_ref().clone();
        items.push(item);
        Env {
            items: std::rc::Rc::new(items),
            ..env.clone()
        }
    }
}

impl MethodCall {
    pub(crate) fn ty(&self) -> Ty {
        match self.method {
            Method::Num => Ty::int(),
            Method::Reduce(_) => match &self.with {
                Some(w) => w.ty.clone(),
                None => select_elem(&self.ty),
            },
            _ => self.ty.clone(),
        }
    }

    pub(crate) fn shape(&self) -> Shape {
        match self.method {
            Method::Num => INT,
            _ => {
                let t = self.ty();
                Shape {
                    width: t.width().max(1),
                    signed: t.signed,
                }
            }
        }
    }

    fn values(&self) -> &[(String, LogicVec)] {
        &self.ty.enum_values
    }

    /// LRM 6.19.5.3: a value that is not in the enum steps to the default
    /// value of the type.
    fn outside(&self) -> LogicVec {
        let w = self.ty.width().max(1);
        if self.ty.four_state {
            LogicVec::xs(w)
        } else {
            LogicVec::zeros(w)
        }
    }

    /// The index of the element at position `p` from the left.
    fn index_at(&self, p: u32) -> i64 {
        match self.ty.unpacked.first() {
            Some(&(l, r)) if r < l => l - i64::from(p),
            Some(&(l, _)) => l + i64::from(p),
            None => i64::from(p),
        }
    }

    fn step(&self, from: usize, n: i64) -> &LogicVec {
        let len = self.values().len() as i64;
        let at = match self.method {
            Method::Prev => (from as i64 - n).rem_euclid(len),
            _ => (from as i64 + n).rem_euclid(len),
        };
        &self.values()[at as usize].1
    }
}

fn method_of(name: &str) -> Option<Method> {
    Some(match name {
        "first" => Method::First,
        "last" => Method::Last,
        "num" => Method::Num,
        "next" => Method::Next,
        "prev" => Method::Prev,
        "sum" => Method::Reduce(BinaryOp::Add),
        "product" => Method::Reduce(BinaryOp::Mul),
        "and" => Method::Reduce(BinaryOp::And),
        "or" => Method::Reduce(BinaryOp::Or),
        "xor" => Method::Reduce(BinaryOp::Xor),
        _ => return None,
    })
}

fn same_bits(a: &LogicVec, b: &LogicVec) -> bool {
    a.width() == b.width() && (0..a.width()).all(|i| a.get(i) == b.get(i))
}

fn reduce(op: BinaryOp, a: &LogicVec, b: &LogicVec) -> LogicVec {
    match op {
        BinaryOp::Add => a.add(b),
        BinaryOp::Mul => a.mul(b),
        BinaryOp::And => a.and(b),
        BinaryOp::Or => a.or(b),
        _ => a.xor(b),
    }
}

impl Elab<'_> {
    /// The method call `e` is, when its object is an enum or a fixed-size
    /// unpacked array of integral elements.
    pub(crate) fn method_call(&mut self, env: &Env, e: &SyntaxNode) -> Option<MethodCall> {
        let (member, list, clause) = match e.kind() {
            SyntaxKind::CallExpr => (
                ast::child(e, SyntaxKind::MemberExpr)?,
                ast::child(e, SyntaxKind::ArgList),
                ast::child(e, SyntaxKind::WithClause),
            ),
            SyntaxKind::MemberExpr => (e.clone(), None, None),
            _ => return None,
        };
        let method = method_of(&ast::name_of(&member)?)?;
        let base = ast::exprs(&member).into_iter().next()?;
        let ty = self.expr_ty(env, &base)?;
        let fits = match method {
            Method::Reduce(_) => {
                ty.unpacked.len() == 1 && !ty.resizable && select_elem(&ty).is_integral()
            }
            _ => {
                ty.base == Base::Enum
                    && ty.unpacked.is_empty()
                    && ty.enum_values.first().map(|v| v.1.width()) == Some(ty.width())
            }
        };
        if !fits {
            return None;
        }
        let args: Vec<SyntaxNode> = list
            .map(|l| l.children().flat_map(|a| ast::exprs(&a)).collect())
            .unwrap_or_default();
        let with = match clause {
            Some(c) => {
                if !matches!(method, Method::Reduce(_)) || args.len() > 1 {
                    return None;
                }
                let name = match args.first() {
                    Some(a) if a.kind() == SyntaxKind::NameExpr => {
                        match ast::path_segments(a).as_slice() {
                            [n] => n.clone(),
                            _ => return None,
                        }
                    }
                    Some(_) => return None,
                    None => "item".to_string(),
                };
                let expr = ast::exprs(&c).into_iter().next()?;
                let mut w = With {
                    name,
                    expr,
                    ty: Ty::int(),
                };
                let probe = w.bind(env, self.item(&ty, &w, 0, None, None));
                let s = self.shape(&probe, &w.expr);
                w.ty = Ty::logic(s.width.max(1), s.signed);
                return Some(MethodCall {
                    method,
                    base,
                    ty,
                    arg: None,
                    with: Some(w),
                });
            }
            None => None,
        };
        let most = usize::from(matches!(method, Method::Next | Method::Prev));
        if args.len() > most {
            return None;
        }
        Some(MethodCall {
            method,
            base,
            ty,
            arg: args.into_iter().next(),
            with,
        })
    }

    /// Where the `with` expression of `m` is read, with its iterator
    /// bound to an element of unknown value, and the expression.
    pub(crate) fn with_scope(&self, env: &Env, m: &MethodCall) -> Option<(Env, SyntaxNode)> {
        let w = m.with.as_ref()?;
        let at = w.bind(env, self.item(&m.ty, w, 0, None, None));
        Some((at, w.expr.clone()))
    }

    fn item(
        &self,
        array: &Ty,
        w: &With,
        index: i64,
        value: Option<LogicVec>,
        expr: Option<Expr>,
    ) -> ItemArg {
        ItemArg {
            name: w.name.clone(),
            ty: select_elem(array),
            index,
            value,
            expr,
        }
    }

    pub(crate) fn method_is_const(&mut self, env: &Env, m: &MethodCall) -> bool {
        match m.method {
            Method::First | Method::Last | Method::Num => true,
            Method::Next | Method::Prev => {
                self.is_const(env, &m.base) && m.arg.iter().all(|a| self.is_const(env, a))
            }
            Method::Reduce(_) => {
                if !self.is_const(env, &m.base) {
                    return false;
                }
                match &m.with {
                    Some(w) => {
                        let zero = LogicVec::zeros(select_elem(&m.ty).width().max(1));
                        let probe = w.bind(env, self.item(&m.ty, w, 0, Some(zero), None));
                        self.is_const(&probe, &w.expr)
                    }
                    None => true,
                }
            }
        }
    }

    fn step_count(&mut self, env: &Env, m: &MethodCall) -> Option<i64> {
        match &m.arg {
            Some(a) => self.try_const(env, a)?.as_i64(),
            None => Some(1),
        }
    }

    /// The value of a method call whose operands are constant.
    pub(crate) fn method_value(&mut self, env: &Env, m: &MethodCall) -> Option<LogicVec> {
        let values = m.values();
        match m.method {
            Method::First => values.first().map(|v| v.1.clone()),
            Method::Last => values.last().map(|v| v.1.clone()),
            Method::Num => Some(LogicVec::from_i64(32, values.len() as i64, true)),
            Method::Next | Method::Prev => {
                let n = self.step_count(env, m)?;
                let v = flatten(&self.eval_to(env, &m.base, &m.ty))?;
                Some(match values.iter().position(|(_, x)| same_bits(x, &v)) {
                    Some(i) => m.step(i, n).clone(),
                    None => m.outside(),
                })
            }
            Method::Reduce(op) => {
                let Value::Array(items) = self.eval_self(env, &m.base) else {
                    return None;
                };
                let elem = select_elem(&m.ty);
                let ew = elem.width().max(1);
                let s = m.shape();
                let (w, signed) = (s.width, s.signed);
                let mut acc: Option<LogicVec> = None;
                for (p, item) in items.iter().enumerate() {
                    let v = flatten(item)?.resize(ew).with_signed(elem.signed);
                    let v = match &m.with {
                        Some(x) => {
                            let at = m.index_at(p as u32);
                            let bound = x.bind(env, self.item(&m.ty, x, at, Some(v), None));
                            self.eval_at(&bound, &x.expr, s)
                        }
                        None => v,
                    }
                    .resize(w)
                    .with_signed(signed);
                    acc = Some(match acc {
                        Some(a) => reduce(op, &a, &v).resize(w).with_signed(signed),
                        None => v,
                    });
                }
                acc
            }
        }
    }

    /// `next` and `prev` with a constant count as a chain of `?:` over the
    /// enum values, and reductions over the array elements.
    pub(crate) fn lower_method(
        &mut self,
        env: &Env,
        m: &MethodCall,
        span: Span,
        dflt: Span,
    ) -> Option<Expr> {
        let s = m.shape();
        let mk = |kind, width, signed| Expr {
            kind,
            width,
            signed,
            span,
        };
        let konst = |v: LogicVec| {
            let (w, sg) = (v.width(), v.is_signed());
            mk(ExprKind::Const(v), w, sg)
        };
        match m.method {
            Method::Next | Method::Prev => {
                let n = self.step_count(env, m)?;
                let base = self.lower_expr(env, &m.base, dflt);
                if base.width != s.width {
                    return None;
                }
                let sg = s.signed;
                let typed = |v: &LogicVec| v.clone().resize(s.width).with_signed(sg);
                let mut out = konst(m.outside().with_signed(sg));
                for (i, (_, v)) in m.values().iter().enumerate().rev() {
                    let hit = mk(
                        ExprKind::Binary(
                            BinaryOp::Eq,
                            Box::new(base.clone()),
                            Box::new(konst(typed(v))),
                        ),
                        1,
                        false,
                    );
                    let to = konst(typed(m.step(i, n)));
                    out = mk(
                        ExprKind::Cond(Box::new(hit), Box::new(to), Box::new(out)),
                        s.width,
                        sg,
                    );
                }
                Some(isolate(out))
            }
            Method::Reduce(op) => {
                let base = self.lower_expr(env, &m.base, dflt);
                let count = m.ty.unpacked.first().map(|&d| crate::ty::dim_size(d))?;
                let elem = select_elem(&m.ty);
                let ew = elem.width().max(1);
                let w = s.width;
                if base.width != ew.checked_mul(count)? {
                    return None;
                }
                let mut acc: Option<Expr> = None;
                for k in (0..count).rev() {
                    let mut item = slice_expr(&base, k * ew, ew);
                    item.signed = elem.signed;
                    if let Some(x) = &m.with {
                        let at = m.index_at(count - 1 - k);
                        let bound = x.bind(env, self.item(&m.ty, x, at, None, Some(item)));
                        let v = self.lower_sized(&bound, &x.expr, span, w);
                        item = with_sign(resize_expr(v, w), s.signed);
                    }
                    acc = Some(match acc {
                        Some(a) => mk(
                            ExprKind::Binary(op, Box::new(a), Box::new(item)),
                            w,
                            s.signed,
                        ),
                        None => item,
                    });
                }
                acc.map(isolate)
            }
            Method::First | Method::Last | Method::Num => self
                .method_value(env, m)
                .map(|v| konst(v.with_signed(s.signed))),
        }
    }
}
