//! Constants (SPEC 5.5): evaluated when the program is checked.

use std::rc::Rc;

use super::{Checker, ItemRef, ValueDef};
use crate::ast::{self, BinOp, ExprKind, UnOp};
use crate::diag::Diagnostic;
use crate::types::Ty;

#[derive(Clone, Debug, PartialEq)]
pub enum ConstVal {
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(Rc<[u8]>),
}

impl ConstVal {
    pub fn ty(&self) -> Ty {
        match self {
            ConstVal::Int(_) => Ty::Int,
            ConstVal::Float(_) => Ty::Float,
            ConstVal::Bool(_) => Ty::Bool,
            ConstVal::Str(_) => Ty::Str,
        }
    }
}

impl Checker<'_> {
    /// The value of a constant, evaluating it on first use.
    pub fn const_value(&mut self, id: u32) -> Option<ConstVal> {
        let c = &self.consts[id as usize];
        match c.state {
            2 => return c.value.clone(),
            1 => {
                let d =
                    Diagnostic::error(c.span, format!("constant `{}` depends on itself", c.name))
                        .label("its value needs its own value");
                self.err(d);
                self.consts[id as usize].state = 2;
                return None;
            }
            _ => {}
        }
        let (m, item) = (c.module, c.item);
        self.consts[id as usize].state = 1;
        let ast = self.modules[m].ast.clone();
        let ast::ItemKind::Const(decl) = &ast.items[item].kind else {
            return None;
        };
        debug_assert!(matches!(self.modules[m].items[item], ItemRef::Const));
        let mut value = self.const_expr(m, &decl.value);
        if let (Some(v), Some(t)) = (&value, &decl.ty) {
            let want = self.resolve_type(m, t, &[]);
            if !want.is_error() && want != v.ty() {
                self.err(
                    Diagnostic::error(
                        decl.value.span,
                        format!("expected `{want}`, found `{}`", v.ty()),
                    )
                    .label(format!("this is a `{}`", v.ty()))
                    .note_at(t.span, "the constant is declared with this type"),
                );
                value = None;
            }
        }
        // A constant that depends on itself was reported while it was
        // being evaluated; it has no value.
        if self.consts[id as usize].state == 2 {
            value = None;
        }
        let c = &mut self.consts[id as usize];
        c.state = 2;
        c.value = value.clone();
        value
    }

    fn const_expr(&mut self, m: usize, e: &ast::Expr) -> Option<ConstVal> {
        let not_const =
            |cx: &mut Checker, what: &str| {
                cx.err(Diagnostic::error(e.span, format!("{what} cannot be used in a constant"))
                .label("not a constant expression")
                .note("a constant is a literal, another constant, or operators applied to those")
                .help("compute the value in a function instead"));
                None
            };
        match &e.kind {
            ExprKind::Int(v) => match i64::try_from(*v) {
                Ok(v) => Some(ConstVal::Int(v)),
                Err(_) => {
                    self.err(Diagnostic::error(e.span, "integer literal is too large")
                        .label("does not fit in a 64-bit Int")
                        .help("the largest Int is 9223372036854775807; use a Float for larger numbers"));
                    None
                }
            },
            ExprKind::Float(v) => Some(ConstVal::Float(*v)),
            ExprKind::Char(c) => Some(ConstVal::Int(*c as i64)),
            ExprKind::Bool(b) => Some(ConstVal::Bool(*b)),
            ExprKind::Str(pieces) => {
                let mut bytes = Vec::new();
                for p in pieces {
                    match p {
                        ast::StrPiece::Lit { value, .. } => bytes.extend_from_slice(value),
                        ast::StrPiece::Raw(text) => bytes.extend_from_slice(text.as_bytes()),
                        ast::StrPiece::Expr(_) => return not_const(self, "string interpolation"),
                    }
                }
                Some(ConstVal::Str(Rc::from(bytes)))
            }
            ExprKind::Paren(inner) => self.const_expr(m, inner),
            ExprKind::Name(name) => match self.lookup_value(m, name) {
                Some(ValueDef::Const(c)) => {
                    self.info.refs.push((e.span, self.consts[c as usize].span));
                    self.const_value(c)
                }
                Some(ValueDef::Fn(_)) => not_const(self, "a function"),
                None => {
                    let mut d = Diagnostic::error(e.span, format!("cannot find `{name}`"))
                        .label("not found");
                    if let Some(s) = super::suggest(name, self.value_names(m).iter()) {
                        d = d.help(format!("did you mean `{s}`?"));
                    }
                    self.err(d);
                    None
                }
            },
            ExprKind::Field { base, name } => {
                let ExprKind::Name(module) = &base.kind else {
                    return not_const(self, "this expression");
                };
                let Some(&target) = self.modules[m].use_modules.get(module) else {
                    return not_const(self, "this expression");
                };
                self.refer_to_module(base.span, target);
                match self.modules[target].values.get(&name.name).copied() {
                    Some(ValueDef::Const(c)) => {
                        let (public, span) =
                            (self.consts[c as usize].public, self.consts[c as usize].span);
                        self.info.refs.push((name.span, span));
                        if !self.visible(m, target, public) {
                            self.private(name.span, &name.name, target, span);
                            return None;
                        }
                        self.const_value(c)
                    }
                    _ => not_const(self, "this expression"),
                }
            }
            ExprKind::Unary {
                op: UnOp::Neg,
                expr,
            } if matches!(expr.kind, ExprKind::Int(v) if v == 1 << 63) => {
                Some(ConstVal::Int(i64::MIN))
            }
            ExprKind::Unary { op, expr } => {
                let v = self.const_expr(m, expr)?;
                let r = match (op, &v) {
                    (UnOp::Neg, ConstVal::Int(i)) => match i.checked_neg() {
                        Some(r) => Some(ConstVal::Int(r)),
                        None => return self.const_fails(e, "integer overflow in negation"),
                    },
                    (UnOp::Neg, ConstVal::Float(f)) => Some(ConstVal::Float(-f)),
                    (UnOp::BitNot, ConstVal::Int(i)) => Some(ConstVal::Int(!i)),
                    (UnOp::Not, ConstVal::Bool(b)) => Some(ConstVal::Bool(!b)),
                    _ => None,
                };
                if r.is_none() {
                    let sym = match op {
                        UnOp::Neg => "-",
                        UnOp::BitNot => "~",
                        UnOp::Not => "not",
                    };
                    self.err(
                        Diagnostic::error(
                            e.span,
                            format!("`{sym}` cannot be applied to `{}`", v.ty()),
                        )
                        .label(format!("this is a `{}`", v.ty())),
                    );
                }
                r
            }
            ExprKind::Binary { op, lhs, rhs } => {
                let a = self.const_expr(m, lhs);
                let b = self.const_expr(m, rhs);
                let (a, b) = (a?, b?);
                self.const_binary(e, *op, a, b)
            }
            ExprKind::Error => None,
            ExprKind::Call { .. } => not_const(self, "a call"),
            _ => not_const(self, "this expression"),
        }
    }

    fn const_fails(&mut self, e: &ast::Expr, what: &str) -> Option<ConstVal> {
        self.err(
            Diagnostic::error(e.span, format!("this constant cannot be computed: {what}"))
                .label("fails when evaluated"),
        );
        None
    }

    fn const_binary(
        &mut self,
        e: &ast::Expr,
        op: BinOp,
        a: ConstVal,
        b: ConstVal,
    ) -> Option<ConstVal> {
        use ConstVal::*;
        let cmp = |o: Option<std::cmp::Ordering>| {
            use std::cmp::Ordering::*;
            Some(Bool(match op {
                BinOp::Eq => o == Some(Equal),
                BinOp::Ne => o != Some(Equal),
                BinOp::Lt => o == Some(Less),
                BinOp::Le => matches!(o, Some(Less | Equal)),
                BinOp::Gt => o == Some(Greater),
                _ => matches!(o, Some(Greater | Equal)),
            }))
        };
        let is_cmp = matches!(
            op,
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
        );
        let r = match (&a, &b) {
            (Int(x), Int(y)) if is_cmp => cmp(x.partial_cmp(y)),
            (Float(x), Float(y)) if is_cmp => cmp(x.partial_cmp(y)),
            (Bool(x), Bool(y)) if is_cmp => cmp(x.partial_cmp(y)),
            (Str(x), Str(y)) if is_cmp => cmp(x.partial_cmp(y)),
            (Bool(x), Bool(y)) => match op {
                BinOp::And => Some(Bool(*x && *y)),
                BinOp::Or => Some(Bool(*x || *y)),
                _ => None,
            },
            (Str(x), Str(y)) if op == BinOp::Add => Some(Str(Rc::from([&x[..], &y[..]].concat()))),
            (Float(x), Float(y)) => match op {
                BinOp::Add => Some(Float(x + y)),
                BinOp::Sub => Some(Float(x - y)),
                BinOp::Mul => Some(Float(x * y)),
                BinOp::Div => Some(Float(x / y)),
                BinOp::Rem => Some(Float(x % y)),
                _ => None,
            },
            (Int(x), Int(y)) => {
                let (x, y) = (*x, *y);
                let checked = match op {
                    BinOp::Add => x.checked_add(y),
                    BinOp::Sub => x.checked_sub(y),
                    BinOp::Mul => x.checked_mul(y),
                    BinOp::Div | BinOp::Rem if y == 0 => {
                        return self.const_fails(e, "division by zero");
                    }
                    BinOp::Div => x.checked_div(y),
                    BinOp::Rem => x.checked_rem(y),
                    BinOp::Shl | BinOp::Shr if !(0..=63).contains(&y) => {
                        return self.const_fails(e, &format!("shift count {y} is out of range"));
                    }
                    BinOp::Shl => Some(x << y),
                    BinOp::Shr => Some(x >> y),
                    BinOp::BitAnd => Some(x & y),
                    BinOp::BitOr => Some(x | y),
                    BinOp::BitXor => Some(x ^ y),
                    _ => {
                        self.err(
                            Diagnostic::error(
                                e.span,
                                format!("`{}` cannot be applied to `Int`", op.symbol()),
                            )
                            .label("both sides are `Int`"),
                        );
                        return None;
                    }
                };
                match checked {
                    Some(v) => Some(Int(v)),
                    None => {
                        return self
                            .const_fails(e, &format!("integer overflow in `{}`", op.symbol()));
                    }
                }
            }
            _ => None,
        };
        if r.is_none() {
            let d = if a.ty() != b.ty() {
                Diagnostic::error(
                    e.span,
                    format!("`{}` needs two values of the same type", op.symbol()),
                )
                .label(format!(
                    "`{}` on the left, `{}` on the right",
                    a.ty(),
                    b.ty()
                ))
            } else {
                Diagnostic::error(
                    e.span,
                    format!("`{}` cannot be applied to `{}`", op.symbol(), a.ty()),
                )
                .label(format!("both sides are `{}`", a.ty()))
            };
            self.err(d);
        }
        r
    }
}
