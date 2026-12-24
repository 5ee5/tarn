//! Checking expressions.

use std::rc::Rc;

use super::body::{Body, DeferredOp, Why};
use super::exhaust::Space;
use super::large::{Large, text};
use super::{Head, plural};
use crate::ast::{self, BinOp, ExprKind, UnOp};
use crate::diag::Diagnostic;
use crate::hir;
use crate::source::Span;
use crate::types::Ty;

impl Body<'_, '_> {
    /// Checks an expression. `hint` is the type the surroundings expect,
    /// if they expect one; the caller still compares the result with it.
    pub fn expr(&mut self, e: &ast::Expr, hint: Option<&Ty>) -> hir::Expr {
        let mut h = self.expr_of_kind(e, hint);
        self.too_large_at(e.span);
        // A type is at most so large (SPEC 16). Three kinds of expression
        // have a type that was looked at before: that of what is in the
        // parentheses, of the last expression of the block, and of the
        // expression, pattern or parameter that gave the binding its type.
        let seen = match &e.kind {
            ExprKind::Paren(_) | ExprKind::Block(_) => true,
            ExprKind::Name(_) => matches!(h.kind, hir::ExprKind::Local(_)),
            _ => false,
        };
        if !seen {
            let known = !h.ty.is_error();
            h.ty = self.fit(h.ty, e.span, Large::Expr);
            // An expression without a type for the size of it gives none
            // to what was expected of it either: what is made of a type
            // that was reported is not reported as well.
            if known
                && h.ty.is_error()
                && let Some(hint) = hint
            {
                self.inf.lose_all(hint);
            }
        }
        h
    }

    fn expr_of_kind(&mut self, e: &ast::Expr, hint: Option<&Ty>) -> hir::Expr {
        let span = e.span;
        match &e.kind {
            ExprKind::Error => self.error_expr(span),
            ExprKind::Int(v) => match i64::try_from(*v) {
                Ok(v) => self.mk(hir::ExprKind::Int(v), Ty::Int, span),
                Err(_) => {
                    self.cx.err(Diagnostic::error(span, "integer literal is too large")
                        .label("does not fit in a 64-bit Int")
                        .help("the largest Int is 9223372036854775807; use a Float for larger numbers"));
                    self.mk(hir::ExprKind::Int(0), Ty::Int, span)
                }
            },
            ExprKind::Float(v) => self.mk(hir::ExprKind::Float(*v), Ty::Float, span),
            ExprKind::Char(c) => self.mk(hir::ExprKind::Int(*c as i64), Ty::Int, span),
            ExprKind::Bool(b) => self.mk(hir::ExprKind::Bool(*b), Ty::Bool, span),
            ExprKind::Unit => self.unit(span),
            ExprKind::Str(pieces) => self.string(pieces, span),
            ExprKind::Name(name) => self.name(name, span),
            ExprKind::TypeName { name, args } => self.type_name_value(name, args, hint, span),
            ExprKind::Paren(inner) => self.expr(inner, hint),
            ExprKind::Tuple(items) => {
                let hints = match hint.map(|h| self.shallow(h)) {
                    Some(Ty::Tuple(ts)) if ts.len() == items.len() => Some(ts),
                    _ => None,
                };
                let items: Vec<hir::Expr> = items
                    .iter()
                    .enumerate()
                    .map(|(i, it)| self.expr(it, hints.as_ref().map(|h| &h[i])))
                    .collect();
                let ty = Ty::Tuple(items.iter().map(|i| i.ty.clone()).collect());
                self.mk(hir::ExprKind::Tuple(items), ty, span)
            }
            ExprKind::List { items } => {
                let elem = match hint.map(|h| self.shallow(h)) {
                    Some(Ty::List(t)) => *t,
                    _ => self.inf.fresh(),
                };
                let mut out = Vec::new();
                for (i, item) in items.iter().enumerate() {
                    let why = if i == 0 {
                        Why::None
                    } else {
                        Why::Elem(items[0].span)
                    };
                    out.push(self.check(item, &elem, why));
                }
                self.mk(hir::ExprKind::List(out), Ty::List(Box::new(elem)), span)
            }
            ExprKind::Map { entries } => self.map_literal(entries, hint, span),
            ExprKind::Unary { op, expr } => self.unary(*op, expr, hint, span),
            ExprKind::Binary { op, lhs, rhs } => self.binary(e, *op, lhs, rhs, hint),
            ExprKind::Field { base, name } => self.field_expr(e, base, name, hint),
            ExprKind::TupleField {
                base,
                index,
                index_span,
            } => {
                let b = self.expr(base, None);
                match self.shallow(&b.ty) {
                    Ty::Tuple(items) => match items.get(*index as usize) {
                        Some(t) => self.mk(
                            hir::ExprKind::TupleField(Box::new(b), *index),
                            t.clone(),
                            span,
                        ),
                        None => {
                            self.cx.err(
                                Diagnostic::error(
                                    *index_span,
                                    format!("this tuple has {} elements", items.len()),
                                )
                                .label(format!("the last one is `.{}`", items.len() - 1)),
                            );
                            self.error_expr(span)
                        }
                    },
                    Ty::Error => self.error_expr(span),
                    other => {
                        let mut d = Diagnostic::error(
                            *index_span,
                            format!(
                                "`.{index}` reads an element of a tuple, but this is `{}`",
                                self.show(&other)
                            ),
                        )
                        .label("not a tuple");
                        if matches!(other, Ty::List(_) | Ty::Str) {
                            d = d
                                .help(format!("elements are read with brackets: `value[{index}]`"));
                        }
                        self.cx.err(d);
                        self.error_expr(span)
                    }
                }
            }
            ExprKind::Call { callee, args } => self.call(e, callee, args, hint),
            ExprKind::Index { base, index } => self.index(base, index, span),
            ExprKind::Try(inner) => self.try_expr(inner, span),
            ExprKind::If { .. } => self.if_expr(e, hint, false),
            ExprKind::Match { .. } => self.match_expr(e, hint, false),
            ExprKind::Block(b) => self.block(b, hint, false),
            ExprKind::Lambda {
                params, ret, body, ..
            } => self.lambda(params, ret.as_ref(), body, hint, span),
        }
    }

    fn string(&mut self, pieces: &[ast::StrPiece], span: Span) -> hir::Expr {
        let mut parts = Vec::new();
        for p in pieces {
            match p {
                ast::StrPiece::Lit { value, .. } => {
                    parts.push(self.mk(hir::ExprKind::Str(Rc::from(&value[..])), Ty::Str, span))
                }
                ast::StrPiece::Raw(text) => parts.push(self.mk(
                    hir::ExprKind::Str(Rc::from(text.as_bytes())),
                    Ty::Str,
                    span,
                )),
                ast::StrPiece::Expr(x) => {
                    let h = self.expr(x, None);
                    if self.shallow(&h.ty) == Ty::Str {
                        parts.push(h);
                    } else {
                        parts.push(self.as_text(h));
                    }
                }
            }
        }
        match parts.len() {
            0 => self.mk(hir::ExprKind::Str(Rc::from(&b""[..])), Ty::Str, span),
            1 => {
                let only = parts.pop().expect("one part");
                hir::Expr { span, ..only }
            }
            _ => self.mk(hir::ExprKind::Concat(parts), Ty::Str, span),
        }
    }

    /// `str(value)`.
    fn as_text(&mut self, value: hir::Expr) -> hir::Expr {
        let span = value.span;
        match self.cx.prelude_fn("str") {
            Some(f) => self.mk(
                hir::ExprKind::Call {
                    func: f,
                    targs: vec![value.ty.clone()],
                    args: vec![value],
                },
                Ty::Str,
                span,
            ),
            None => self.error_expr(span),
        }
    }

    fn map_literal(
        &mut self,
        entries: &[(ast::Expr, ast::Expr)],
        hint: Option<&Ty>,
        span: Span,
    ) -> hir::Expr {
        let Some(map) = self.cx.program.lang.map else {
            return self.error_expr(span);
        };
        let (k, v) = match hint.map(|h| self.shallow(h)) {
            Some(Ty::Adt(id, _, args)) if id == map => (args[0].clone(), args[1].clone()),
            _ => (self.inf.fresh(), self.inf.fresh()),
        };
        let ty = self.cx.adt_ty(map, vec![k.clone(), v.clone()]);
        let method = |b: &Self, name: &str| {
            b.cx.methods
                .get(&(Head::Adt(map), name.to_string()))
                .copied()
        };
        let mut pairs = Vec::new();
        for (i, (key, value)) in entries.iter().enumerate() {
            let first = (entries[0].0.span, entries[0].1.span);
            let hk = self.check(key, &k, if i == 0 { Why::None } else { Why::Key(first.0) });
            let hv = self.check(
                value,
                &v,
                if i == 0 {
                    Why::None
                } else {
                    Why::Value(first.1)
                },
            );
            let pair_span = key.span.to(value.span);
            pairs.push(self.mk(
                hir::ExprKind::Tuple(vec![hk, hv]),
                Ty::Tuple(vec![k.clone(), v.clone()]),
                pair_span,
            ));
        }
        let targs = vec![k.clone(), v.clone()];
        if pairs.is_empty() {
            return match method(self, "new") {
                Some(f) => self.mk(
                    hir::ExprKind::Call {
                        func: f,
                        targs,
                        args: Vec::new(),
                    },
                    ty,
                    span,
                ),
                None => self.error_expr(span),
            };
        }
        let list = self.mk(
            hir::ExprKind::List(pairs),
            Ty::List(Box::new(Ty::Tuple(vec![k, v]))),
            span,
        );
        match method(self, "from_entries") {
            Some(f) => self.mk(
                hir::ExprKind::Call {
                    func: f,
                    targs,
                    args: vec![list],
                },
                ty,
                span,
            ),
            None => self.error_expr(span),
        }
    }

    fn unary(&mut self, op: UnOp, inner: &ast::Expr, hint: Option<&Ty>, span: Span) -> hir::Expr {
        match op {
            UnOp::Neg => {
                // `-9223372036854775808` is the one literal that needs its sign.
                if let ExprKind::Int(v) = inner.kind
                    && v == 1 << 63
                {
                    return self.mk(hir::ExprKind::Int(i64::MIN), Ty::Int, span);
                }
                let x = self.expr(inner, hint);
                let t = self.shallow(&x.ty);
                match &t {
                    Ty::Int | Ty::Float | Ty::Error | Ty::Never => {}
                    Ty::Var(_) => self.deferred.push((DeferredOp::Neg, t.clone(), span)),
                    other => {
                        self.cx.err(
                            Diagnostic::error(
                                span,
                                format!("`-` cannot be applied to `{}`", self.show(other)),
                            )
                            .label("not a number")
                            .note("`-` negates an `Int` or a `Float`"),
                        );
                        return self.error_expr(span);
                    }
                }
                self.mk(hir::ExprKind::Unary(hir::UnOp::Neg, Box::new(x)), t, span)
            }
            UnOp::BitNot => {
                let x = self.check(inner, &Ty::Int, Why::None);
                self.mk(
                    hir::ExprKind::Unary(hir::UnOp::BitNot, Box::new(x)),
                    Ty::Int,
                    span,
                )
            }
            UnOp::Not => {
                let x = self.check(inner, &Ty::Bool, Why::Operand("not"));
                self.mk(
                    hir::ExprKind::Unary(hir::UnOp::Not, Box::new(x)),
                    Ty::Bool,
                    span,
                )
            }
        }
    }

    pub fn binary(
        &mut self,
        e: &ast::Expr,
        op: BinOp,
        lhs: &ast::Expr,
        rhs: &ast::Expr,
        hint: Option<&Ty>,
    ) -> hir::Expr {
        let span = e.span;
        match op {
            BinOp::And | BinOp::Or => {
                let l = self.check(lhs, &Ty::Bool, Why::Operand(op.symbol()));
                let r = self.check(rhs, &Ty::Bool, Why::Operand(op.symbol()));
                self.mk(
                    hir::ExprKind::Binary(op, Box::new(l), Box::new(r)),
                    Ty::Bool,
                    span,
                )
            }
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                let l = self.expr(lhs, None);
                let r = self.expr(rhs, Some(&l.ty));
                let ok =
                    self.is_never(&l.ty) || self.is_never(&r.ty) || self.inf.unify(&l.ty, &r.ty);
                if !ok {
                    let (a, b) = (self.inf.zonk(&l.ty), self.inf.zonk(&r.ty));
                    let (left, right, shown) = self.inf.texts(&a, &b);
                    let mut d =
                        Diagnostic::error(span, format!("cannot compare `{left}` with `{right}`"))
                            .label(format!("`{left}` on the left, `{right}` on the right"))
                            .note(format!(
                                "both sides of `{}` must have the same type",
                                op.symbol()
                            ));
                    for note in shown {
                        d = d.note(note);
                    }
                    let inner = |t: &Ty| match t {
                        Ty::Adt(id, _, args) if Some(*id) == self.cx.program.lang.option => {
                            args.first().cloned()
                        }
                        _ => None,
                    };
                    if inner(&a).as_ref() == Some(&b) || inner(&b).as_ref() == Some(&a) {
                        d = d.help("one side is an option: compare with `Some(...)`, or take the value out first");
                    } else if matches!((&a, &b), (Ty::Int, Ty::Float) | (Ty::Float, Ty::Int)) {
                        d = d.help("convert one side with `.to_float()` or `.to_int()`");
                    } else if let Some(h) = self.conversion_help(&a, &b) {
                        d = d.help(h);
                    }
                    self.cx.err(d);
                }
                self.mk(
                    hir::ExprKind::Binary(op, Box::new(l), Box::new(r)),
                    Ty::Bool,
                    span,
                )
            }
            _ => {
                let l = self.expr(lhs, hint);
                let r = self.expr(rhs, Some(&l.ty));
                self.arith(op, l, r, span)
            }
        }
    }

    /// An arithmetic or bitwise operator applied to two checked operands.
    pub fn arith(&mut self, op: BinOp, l: hir::Expr, r: hir::Expr, span: Span) -> hir::Expr {
        let (lt, rt) = (self.shallow(&l.ty), self.shallow(&r.ty));
        if lt.is_error() || rt.is_error() {
            return self.mk(
                hir::ExprKind::Binary(op, Box::new(l), Box::new(r)),
                Ty::Error,
                span,
            );
        }
        if lt == Ty::Never || rt == Ty::Never {
            let ty = if lt == Ty::Never { rt } else { lt };
            return self.mk(
                hir::ExprKind::Binary(op, Box::new(l), Box::new(r)),
                ty,
                span,
            );
        }
        if !self.inf.unify(&lt, &rt) {
            let (a, b) = (self.inf.zonk(&lt), self.inf.zonk(&rt));
            let (left, right, shown) = self.inf.texts(&a, &b);
            let mut d = Diagnostic::error(
                span,
                format!("`{}` needs two values of the same type", op.symbol()),
            )
            .label(format!("`{left}` on the left, `{right}` on the right"));
            for note in shown {
                d = d.note(note);
            }
            if matches!((&a, &b), (Ty::Int, Ty::Float) | (Ty::Float, Ty::Int)) {
                d = d
                    .note("numbers are never converted automatically")
                    .help("convert one side with `.to_float()` or `.to_int()`");
            } else if op == BinOp::Add && (a == Ty::Str || b == Ty::Str) {
                d = d.help("to build text, put the values in a string: `\"{a}{b}\"`, or convert with `str(...)`");
            } else if op == BinOp::Mul
                && matches!((&a, &b), (Ty::Str, Ty::Int) | (Ty::Int, Ty::Str))
            {
                d = d.help("to repeat a string, use `text.repeat(n)`");
            } else if [&a, &b]
                .iter()
                .any(|t| matches!(t, Ty::Adt(id, _, _) if Some(*id) == self.cx.program.lang.option))
            {
                d = d.help("one side may be `None`: take the value out first with `match`, `if let Some(x) = ...`, `.unwrap_or(...)` or `?`");
            } else if [&a, &b]
                .iter()
                .any(|t| matches!(t, Ty::Adt(id, _, _) if Some(*id) == self.cx.program.lang.result))
            {
                d = d
                    .help("one side may be an error: take the value out first with `match` or `?`");
            }
            self.cx.err(d);
            self.poison(&lt);
            self.poison(&rt);
            return self.mk(
                hir::ExprKind::Binary(op, Box::new(l), Box::new(r)),
                Ty::Error,
                span,
            );
        }
        let t = self.shallow(&lt);
        let mut ty = t.clone();
        match &t {
            Ty::Var(_) => self
                .deferred
                .push((DeferredOp::Binary(op), t.clone(), span)),
            _ => {
                if !self.check_operator(op, &t, span) {
                    ty = Ty::Error;
                }
            }
        }
        self.mk(
            hir::ExprKind::Binary(op, Box::new(l), Box::new(r)),
            ty,
            span,
        )
    }

    /// Reports an operator applied to a type it does not work on.
    pub fn check_operator(&mut self, op: BinOp, t: &Ty, span: Span) -> bool {
        let ok = match op {
            BinOp::Add => matches!(t, Ty::Int | Ty::Float | Ty::Str),
            BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem => matches!(t, Ty::Int | Ty::Float),
            _ => matches!(t, Ty::Int),
        };
        if ok {
            return true;
        }
        let sym = op.symbol();
        let works_on = match op {
            BinOp::Add => "`+` adds two `Int`s or two `Float`s, and joins two `Str`s",
            BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem => {
                "this operator works on two `Int`s or two `Float`s"
            }
            _ => "this operator works on two `Int`s",
        };
        let mut d = Diagnostic::error(
            span,
            format!("`{sym}` cannot be applied to `{}`", self.show(t)),
        )
        .label(format!("both sides are `{}`", self.show(t)))
        .note(works_on);
        d = match (op, t) {
            (BinOp::BitAnd, Ty::Bool) => d.help("for booleans, use `and`"),
            (BinOp::BitOr, Ty::Bool) => d.help("for booleans, use `or`"),
            (BinOp::Add, Ty::List(_)) => d.help("to join lists, use `a.extend(b)`, which adds the elements of `b` to `a`"),
            (BinOp::Mul, Ty::Str) => d.help("to repeat a string, use `text.repeat(n)`"),
            (_, Ty::Adt(id, _, _)) if Some(*id) == self.cx.program.lang.option => d.help("an option must be opened first: `match`, `if let Some(x) = ...` or `.unwrap_or(...)`"),
            _ => d,
        };
        self.cx.err(d);
        false
    }

    fn index(&mut self, base: &ast::Expr, index: &ast::Expr, span: Span) -> hir::Expr {
        let b = self.expr(base, None);
        // `first[Int](xs)`: type arguments, as other languages write them.
        if let (Ty::Fn(..), ExprKind::TypeName { .. }) = (self.shallow(&b.ty), &index.kind) {
            {
                let at = Span::new(span.file, base.span.hi as usize, span.hi as usize);
                self.cx.err(Diagnostic::error(at, "type arguments are not written in a call")
                    .label("remove this")
                    .note("the types of a generic function are worked out from its arguments and from the type expected of its result"));
                let ty = b.ty.clone();
                self.poison(&ty);
                return self.error_expr(span);
            }
        }
        match self.shallow(&b.ty) {
            Ty::List(t) => {
                let i = self.check(index, &Ty::Int, Why::Index);
                self.mk(hir::ExprKind::Index(Box::new(b), Box::new(i)), *t, span)
            }
            Ty::Str => {
                let i = self.check(index, &Ty::Int, Why::Index);
                self.mk(
                    hir::ExprKind::Index(Box::new(b), Box::new(i)),
                    Ty::Int,
                    span,
                )
            }
            Ty::Adt(id, _, args) if Some(id) == self.cx.program.lang.map => {
                let k = self.check(index, &args[0], Why::Index);
                match self
                    .cx
                    .methods
                    .get(&(Head::Adt(id), "at".to_string()))
                    .copied()
                {
                    Some(f) => {
                        let ty = args[1].clone();
                        self.mk(
                            hir::ExprKind::Call {
                                func: f,
                                targs: args,
                                args: vec![b, k],
                            },
                            ty,
                            span,
                        )
                    }
                    None => self.error_expr(span),
                }
            }
            Ty::Error => {
                self.expr(index, None);
                self.error_expr(span)
            }
            other => {
                self.expr(index, None);
                let mut d = Diagnostic::error(
                    base.span,
                    format!("cannot index a value of type `{}`", self.show(&other)),
                )
                .label("not a list, a string or a map");
                d = match other {
                    Ty::Tuple(_) => d.help("the elements of a tuple are read with `.0`, `.1`, ..."),
                    Ty::Var(_) => d.note("the type of this value is not known yet; a type annotation would help"),
                    Ty::Unit => d.note("`()` is what an expression without a value has, such as a call to a function with no `->`"),
                    Ty::Adt(id, _, _) if Some(id) == self.cx.program.lang.option => d.help("an option must be opened first: `match`, `if let Some(x) = ...` or `.unwrap_or(...)`"),
                    _ => d,
                };
                self.cx.err(d);
                self.error_expr(span)
            }
        }
    }

    fn try_expr(&mut self, inner: &ast::Expr, span: Span) -> hir::Expr {
        let x = self.expr(inner, None);
        let xt = self.shallow(&x.ty);
        let ret = self.ctx().ret.clone();
        let ret_span = self.ctx().ret_span;
        let (option, result) = (self.cx.option(), self.cx.result());
        let q = Span::new(
            span.file,
            span.hi.saturating_sub(1) as usize,
            span.hi as usize,
        );
        let (adt, ok_ty, err_ty) = match &xt {
            Ty::Adt(id, _, args) if *id == option => (option, args[0].clone(), None),
            Ty::Adt(id, _, args) if *id == result => {
                (result, args[0].clone(), Some(args[1].clone()))
            }
            Ty::Error => return self.error_expr(span),
            other => {
                let mut d = Diagnostic::error(q, format!("`?` cannot be applied to `{}`", self.show(other)))
                    .label("works on `Option` and `Result` values")
                    .note("`?` takes the value out of `Some(...)` or `Ok(...)`, and returns early otherwise");
                if matches!(other, Ty::Var(_)) {
                    d = d.note(
                        "the type of this value is not known yet; a type annotation would help",
                    );
                }
                self.cx.err(d);
                return self.error_expr(span);
            }
        };
        let fresh = self.inf.fresh();
        let want = match &err_ty {
            None => self.cx.adt_ty(option, vec![fresh]),
            Some(e) => self.cx.adt_ty(result, vec![fresh, e.clone()]),
        };
        if !self.inf.unify(&ret, &want) {
            let r = self.inf.zonk(&ret);
            let kind = if err_ty.is_none() {
                "an option"
            } else {
                "a result"
            };
            let mut d = Diagnostic::error(
                q,
                format!(
                    "`?` cannot be used here: the function returns `{}`",
                    text(&r)
                ),
            );
            d = match (&r, &err_ty) {
                (Ty::Adt(id, _, args), Some(e)) if *id == result => d
                    .label(format!("this passes up a `{}`, but the function's error type is `{}`", self.show(e), text(&args[1])))
                    .help("convert the error first: `.map_err(fn(e) => ...)?`"),
                (Ty::Adt(id, _, _), None) if *id == result => d
                    .label("this is an option, but the function returns a result")
                    .help("say what the error is: `.ok_or(error)?`"),
                (Ty::Adt(id, _, _), Some(_)) if *id == option => d
                    .label("this is a result, but the function returns an option")
                    .help("drop the error with `.ok()?`"),
                _ => d
                    .label(format!("`?` returns early from the function, which needs {kind} as the return type"))
                    .help("handle the other case here with `match`, or change the function's return type"),
            };
            if let Some(s) = ret_span {
                d = d.note_at(s, "the function's return type");
            }
            self.cx.err(d);
            return self.mk(hir::ExprKind::Unit, ok_ty, span);
        }
        // match x { Some(v) => v, None => return None }
        let v = self.new_local("<value>", ok_ty.clone(), false, span);
        let good = hir::Arm {
            pat: hir::Pat::Variant {
                adt,
                variant: 0,
                args: vec![hir::Pat::Bind(v)],
            },
            guard: None,
            body: self.mk(hir::ExprKind::Local(v), ok_ty.clone(), span),
        };
        let bad = match err_ty {
            None => {
                let none = self.mk(
                    hir::ExprKind::Variant {
                        adt,
                        variant: 1,
                        args: Vec::new(),
                    },
                    ret.clone(),
                    span,
                );
                hir::Arm {
                    pat: hir::Pat::Variant {
                        adt,
                        variant: 1,
                        args: Vec::new(),
                    },
                    guard: None,
                    body: self.mk(hir::ExprKind::Return(Some(Box::new(none))), Ty::Never, span),
                }
            }
            Some(e) => {
                let ev = self.new_local("<error>", e.clone(), false, span);
                let read = self.mk(hir::ExprKind::Local(ev), e, span);
                let err = self.mk(
                    hir::ExprKind::Variant {
                        adt,
                        variant: 1,
                        args: vec![read],
                    },
                    ret.clone(),
                    span,
                );
                hir::Arm {
                    pat: hir::Pat::Variant {
                        adt,
                        variant: 1,
                        args: vec![hir::Pat::Bind(ev)],
                    },
                    guard: None,
                    body: self.mk(hir::ExprKind::Return(Some(Box::new(err))), Ty::Never, span),
                }
            }
        };
        self.mk(
            hir::ExprKind::Match {
                scrutinee: Box::new(x),
                arms: vec![good, bad],
            },
            ok_ty,
            span,
        )
    }

    pub fn if_expr(&mut self, e: &ast::Expr, hint: Option<&Ty>, discard: bool) -> hir::Expr {
        let ExprKind::If { cond, then, else_ } = &e.kind else {
            return self.error_expr(e.span);
        };
        let span = e.span;
        let no_else = else_.is_none();
        if no_else && !discard {
            // Used as a value: without an `else` there is none.
            let want = hint.map(|h| self.inf.shown(h));
            if let Some(want) =
                want.filter(|w| !matches!(w, Ty::Unit | Ty::Var(_) | Ty::Error | Ty::Never))
            {
                let head = Span::new(span.file, span.lo as usize, span.lo as usize + 2);
                self.cx.err(
                    Diagnostic::error(head, "this `if` has no `else`, so it has no value")
                        .label(format!("a `{}` is expected here", text(&want)))
                        .help("add an `else` branch that gives the value for the other case"),
                );
                let mut h = self.if_expr(e, None, true);
                h.ty = Ty::Error;
                return h;
            }
        }
        match &**cond {
            ast::Cond::Expr(c) => {
                let c = self.check(c, &Ty::Bool, Why::Cond("`if`"));
                let t = self.block(then, if no_else { None } else { hint }, discard || no_else);
                let (f, ty) = self.else_branch(&t, then, else_.as_deref(), hint, discard, span);
                self.mk(
                    hir::ExprKind::If(Box::new(c), Box::new(t), Box::new(f)),
                    ty,
                    span,
                )
            }
            ast::Cond::Let { pat, value } => {
                let v = self.expr(value, None);
                let vty = v.ty.clone();
                self.push_scope();
                let p = self.pattern(pat, &vty);
                let t = self.block(then, if no_else { None } else { hint }, discard || no_else);
                self.pop_scope();
                let (f, ty) = self.else_branch(&t, then, else_.as_deref(), hint, discard, span);
                let arms = vec![
                    hir::Arm {
                        pat: p,
                        guard: None,
                        body: t,
                    },
                    hir::Arm {
                        pat: hir::Pat::Wild,
                        guard: None,
                        body: f,
                    },
                ];
                self.mk(
                    hir::ExprKind::Match {
                        scrutinee: Box::new(v),
                        arms,
                    },
                    ty,
                    span,
                )
            }
        }
    }

    /// The `else` part of an `if`, and the type of the whole `if`.
    fn else_branch(
        &mut self,
        t: &hir::Expr,
        then: &ast::Block,
        else_: Option<&ast::Expr>,
        hint: Option<&Ty>,
        discard: bool,
        span: Span,
    ) -> (hir::Expr, Ty) {
        let Some(x) = else_ else {
            return (self.unit(span), Ty::Unit);
        };
        if discard {
            let f = self.stmt_expr(x);
            let ty = if self.is_never(&t.ty) && self.is_never(&f.ty) {
                Ty::Never
            } else {
                Ty::Unit
            };
            return (f, ty);
        }
        let then_never = self.is_never(&t.ty);
        let tty = t.ty.clone();
        let f = self.expr(x, if then_never { hint } else { Some(&tty) });
        if then_never {
            let ty = f.ty.clone();
            return (f, ty);
        }
        let first = then.stmts.last().map(|s| s.span).unwrap_or(then.span);
        // Point at the value of the second branch, not at the whole block.
        let at = match &x.kind {
            ExprKind::Block(b) => b.stmts.last().map(|s| s.span).unwrap_or(b.span),
            _ => x.span,
        };
        if self.is_never(&f.ty) || self.inf.unify(&tty, &f.ty) {
            return (f, tty);
        }
        if !matches!(x.kind, ExprKind::If { .. }) || !self.shallow(&f.ty).is_error() {
            self.mismatch(at, &tty, &f.ty, Why::Branch(first));
        }
        (f, Ty::Error)
    }

    pub fn match_expr(&mut self, e: &ast::Expr, hint: Option<&Ty>, discard: bool) -> hir::Expr {
        let ExprKind::Match {
            scrutinee, arms, ..
        } = &e.kind
        else {
            return self.error_expr(e.span);
        };
        let span = e.span;
        let s = self.expr(scrutinee, None);
        let sty = s.ty.clone();
        let result = match hint {
            Some(h) => h.clone(),
            None => self.inf.fresh(),
        };
        let mut out = Vec::new();
        let mut all_never = true;
        let mut first: Option<Span> = None;
        let mut bad_pattern = false;
        for arm in arms {
            self.push_scope();
            let pat = self.pattern(&arm.pat, &sty);
            bad_pattern |= self.pat_bad;
            let guard = arm
                .guard
                .as_ref()
                .map(|g| self.check(g, &Ty::Bool, Why::Cond("a guard")));
            let body = if discard {
                let b = self.stmt_expr(&arm.body);
                self.without_value(b)
            } else {
                let b = self.expr(&arm.body, Some(&result));
                self.coerce(b, &result, Why::Arm(first))
            };
            if !self.is_never(&body.ty) {
                all_never = false;
                first.get_or_insert(arm.body.span);
            }
            self.pop_scope();
            out.push(hir::Arm { pat, guard, body });
        }

        // Reachability of each arm, then coverage of the whole.
        let (unreachable, missing) = {
            let space = Space {
                program: &self.cx.program,
                infer: &self.inf,
            };
            let mut rows: Vec<hir::Pat> = Vec::new();
            let mut unreachable = Vec::new();
            for (i, arm) in out.iter().enumerate() {
                if !space.useful(&rows, &arm.pat, &sty) {
                    unreachable.push(i);
                }
                if arm.guard.is_none() {
                    rows.push(arm.pat.clone());
                }
            }
            (unreachable, space.missing(&rows, &sty))
        };
        // A pattern that is itself wrong says nothing about the other arms.
        let sty_known = !self.shallow(&sty).is_error() && !bad_pattern;
        for i in unreachable {
            if sty_known {
                self.cx.err(
                    Diagnostic::error(arms[i].pat.span, "this arm can never be reached")
                        .label("every value it matches is taken by an earlier arm")
                        .help("remove the arm, or move it above the arm that covers it"),
                );
            }
        }
        if let Some(w) = missing
            && sty_known
        {
            let head = Span::new(span.file, span.lo as usize, scrutinee.span.hi as usize);
            let mut d = Diagnostic::error(head, "this `match` does not cover every case");
            d = if w == "_" {
                d.label(format!(
                    "some values of `{}` are not matched",
                    self.show(&sty)
                ))
            } else {
                d.label(format!("`{w}` is not matched"))
            };
            if out.iter().any(|a| a.guard.is_some()) {
                d = d.note("an arm with an `if` guard may be skipped, so it does not count as covering its pattern");
            }
            d = if w == "_" {
                d.help("add a catch-all arm at the end: `_ => ...`")
            } else {
                d.help(format!(
                    "add an arm for it (`{w} => ...`), or a catch-all arm (`_ => ...`)"
                ))
            };
            self.cx.err(d);
        }
        let ty = if all_never {
            Ty::Never
        } else if discard {
            Ty::Unit
        } else {
            result
        };
        self.mk(
            hir::ExprKind::Match {
                scrutinee: Box::new(s),
                arms: out,
            },
            ty,
            span,
        )
    }

    fn lambda(
        &mut self,
        params: &[ast::Param],
        ret: Option<&ast::TypeExpr>,
        body: &ast::FnBody,
        hint: Option<&Ty>,
        span: Span,
    ) -> hir::Expr {
        let mut wrong_count = false;
        let expected = match hint.map(|h| self.shallow(h)) {
            Some(Ty::Fn(ps, r)) if ps.len() == params.len() => Some((ps, *r)),
            Some(Ty::Fn(ps, r)) => {
                let (want, got) = (ps.len(), params.len());
                self.cx.err(Diagnostic::error(span, format!("this lambda takes {got} parameter{}, but a function of {want} is expected here", plural(got)))
                    .label(format!("expected `{}`", self.show(&Ty::Fn(ps.clone(), r.clone()))))
                    .help(format!("write it with {want} parameter{}", plural(want))));
                self.poison(&Ty::Fn(ps, r));
                wrong_count = true;
                None
            }
            _ => None,
        };
        if let Some(extra) = params.get(super::MAX_FIELDS) {
            self.cx.err(
                Diagnostic::error(
                    extra.name.span,
                    format!(
                        "a function can have at most {} parameters",
                        super::MAX_FIELDS
                    ),
                )
                .label(format!("parameter {} starts here", super::MAX_FIELDS + 1))
                .help("pass a struct or a list instead"),
            );
        }
        // The type that would have said what the parameters are was given
        // up for its size (SPEC 16): they are not asked for.
        let lost = hint.is_some_and(|h| self.inf.gave_up(h));
        let mut ptys = Vec::new();
        for (i, p) in params.iter().enumerate() {
            ptys.push(match (&p.ty, &expected) {
                (Some(t), _) => self.ty(t),
                // What is expected may be larger than a type may be.
                (None, Some((ps, _))) => self.fit(ps[i].clone(), p.name.span, Large::Param),
                (None, None) if wrong_count || lost => Ty::Error,
                (None, None) => self.inf.fresh(),
            });
        }
        let rty = match (ret, &expected) {
            (Some(t), _) => self.ty(t),
            (None, Some((_, r))) => self.fit(r.clone(), span, Large::Result),
            (None, None) if lost => Ty::Error,
            (None, None) => self.inf.fresh(),
        };
        let module = self.m;
        let is_std = self.cx.modules[module].is_std;
        self.cx.program.fns.push(hir::Function {
            name: "<lambda>".to_string(),
            module: module as u32,
            is_std,
            public: false,
            type_params: Vec::new(),
            captures: Vec::new(),
            params: 0,
            param_types: Vec::new(),
            ret: Ty::Unit,
            locals: Vec::new(),
            body: None,
            intrinsic: None,
            span,
        });
        let id = hir::FnId(self.cx.program.fns.len() as u32 - 1);
        self.push_fn(id, rty.clone(), ret.map(|t| t.span), true);
        let mut seen: Vec<&str> = Vec::new();
        for (p, ty) in params.iter().zip(&ptys) {
            if seen.contains(&p.name.name.as_str()) {
                self.cx.err(
                    Diagnostic::error(
                        p.name.span,
                        format!("parameter `{}` is listed twice", p.name.name),
                    )
                    .label("already a parameter"),
                );
            }
            seen.push(&p.name.name);
            self.declare(&p.name.name, p.name.span, ty.clone(), false);
        }
        let body = self.fn_body(body, &rty);
        let captures = self.pop_fn(body, ptys.clone());
        let ty = if wrong_count {
            Ty::Error
        } else {
            Ty::Fn(ptys, Box::new(rty))
        };
        self.mk(hir::ExprKind::Lambda { func: id, captures }, ty, span)
    }
}
