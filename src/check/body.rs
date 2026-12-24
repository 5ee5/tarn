//! Checking function bodies: scopes, statements and the bookkeeping of
//! type inference. Expressions are in `expr.rs`, calls in `call.rs` and
//! patterns in `pat.rs`.

use std::collections::HashMap;
use std::rc::Rc;

use super::exhaust::Space;
use super::infer::Infer;
use super::large::{Large, is_leaf, text};
use super::{Checker, TypeDef};
use crate::ast::{self, BinOp, ExprKind, StmtKind};
use crate::diag::Diagnostic;
use crate::hir::{self, FnId, LocalId};
use crate::source::Span;
use crate::types::Ty;

/// Why a type was expected; shown as a note under a mismatch.
pub(super) enum Why {
    None,
    Return(Option<Span>),
    Annotation(Span),
    Arg { what: String, def: Option<Span> },
    Field(Span),
    Elem(Span),
    Key(Span),
    Value(Span),
    Branch(Span),
    Arm(Option<Span>),
    Assign(Option<Span>),
    Cond(&'static str),
    Operand(&'static str),
    Index,
}

/// Where to point when a value has the wrong type: at the last expression
/// of a block, not at the whole block.
fn value_span(e: &hir::Expr) -> Span {
    match &e.kind {
        hir::ExprKind::Block(_, Some(tail)) => value_span(tail),
        _ => e.span,
    }
}

pub(super) enum DeferredOp {
    Binary(BinOp),
    Neg,
}

struct Loop {
    has_break: bool,
}

pub(super) struct FnCtx {
    pub id: FnId,
    pub locals: Vec<hir::Local>,
    pub local_spans: Vec<Span>,
    scopes: Vec<Vec<(String, LocalId)>>,
    pub ret: Ty,
    pub ret_span: Option<Span>,
    loops: Vec<Loop>,
    /// The outer local and the local that holds its copy in the lambda.
    captures: Vec<(LocalId, LocalId)>,
    is_lambda: bool,
}

pub(super) struct Body<'c, 'a> {
    pub cx: &'c mut Checker<'a>,
    pub m: usize,
    pub inf: Infer,
    pub fns: Vec<FnCtx>,
    pub tparams: Vec<Rc<str>>,
    /// The function and its lambdas, to be finished together.
    done: Vec<FnId>,
    pub deferred: Vec<(DeferredOp, Ty, Span)>,
    /// Whether the last pattern checked had an error of its own.
    pub pat_bad: bool,
    hovers: Vec<(Span, FnId, LocalId)>,
    /// The places whose types still had unknowns in them when they were
    /// found to be within the limit (SPEC 16): `inf` watches them.
    places: Vec<(Span, Large)>,
    /// Where a type was reported as too large, or made one too large.
    too_large: Vec<Span>,
}

pub(super) fn check_function(
    cx: &mut Checker,
    m: usize,
    id: FnId,
    f: &ast::FnDecl,
    body: &ast::FnBody,
) {
    let sig = &cx.sigs[id.0 as usize];
    let (params, ret, tparams) = (sig.params.clone(), sig.ret.clone(), sig.type_params.clone());
    let mut b = Body::new(cx, m, tparams);
    b.push_fn(id, ret.clone(), f.ret.as_ref().map(|t| t.span), false);
    for (p, ty) in f.params.iter().zip(&params) {
        b.declare(&p.name.name, p.name.span, ty.clone(), false);
    }
    let body = b.fn_body(body, &ret);
    b.pop_fn(body, params);
    b.finish();
}

pub(super) fn check_test(cx: &mut Checker, m: usize, id: FnId, t: &ast::TestDecl) {
    let mut b = Body::new(cx, m, Vec::new());
    b.push_fn(id, Ty::Unit, None, false);
    let body = b.block(&t.body, None, true);
    b.pop_fn(body, Vec::new());
    b.finish();
}

impl<'c, 'a> Body<'c, 'a> {
    fn new(cx: &'c mut Checker<'a>, m: usize, tparams: Vec<Rc<str>>) -> Body<'c, 'a> {
        Body {
            cx,
            m,
            inf: Infer::default(),
            fns: Vec::new(),
            tparams,
            done: Vec::new(),
            deferred: Vec::new(),
            pat_bad: false,
            hovers: Vec::new(),
            places: Vec::new(),
            too_large: Vec::new(),
        }
    }

    // ---- Small helpers ----

    pub fn mk(&self, kind: hir::ExprKind, ty: Ty, span: Span) -> hir::Expr {
        hir::Expr { kind, ty, span }
    }

    /// Stands in for an expression that was reported as an error.
    pub fn error_expr(&self, span: Span) -> hir::Expr {
        self.mk(hir::ExprKind::Unit, Ty::Error, span)
    }

    pub fn unit(&self, span: Span) -> hir::Expr {
        self.mk(hir::ExprKind::Unit, Ty::Unit, span)
    }

    pub fn shallow(&self, ty: &Ty) -> Ty {
        self.inf.shallow(ty)
    }

    /// A type as it is shown in messages.
    pub fn show(&self, ty: &Ty) -> String {
        self.inf.text(ty)
    }

    // ---- The size of types (SPEC 16) ----

    /// The type of a place of the program, as it may be used: `ty` if it
    /// has no more parts than a type may have, and `Ty::Error` after an
    /// error if it has. A type with unknowns in it is watched from here
    /// on, since it grows when they are bound.
    #[inline]
    pub fn fit(&mut self, ty: Ty, span: Span, what: Large) -> Ty {
        if is_leaf(&ty) {
            return ty;
        }
        self.fit_parts(ty, span, what)
    }

    fn fit_parts(&mut self, ty: Ty, span: Span, what: Large) -> Ty {
        let (parts, open) = self.inf.measure(&ty);
        if parts > super::instances::MAX_PARTS {
            // A type with something in it that has had its message is
            // not reported for its size as well.
            let size = self.inf.size(&ty);
            if !size.broken && !self.said_too_large(span) {
                let d = self.cx.too_large(span, what, &size);
                self.cx.err(d);
                self.too_large.push(span);
            }
            // The place has no type, and so the unknown parts of the one
            // it would have had are not found out through it: if they
            // stay unknown, they are not reported as types that cannot
            // be told.
            self.inf.excuse(&ty);
            return Ty::Error;
        }
        if !open.is_empty() {
            self.places.push((span, what));
            self.inf
                .watch(ty.clone(), parts, &open, self.places.len() as u32 - 1);
        }
        ty
    }

    /// Whether a type was reported as too large at `span` or around it.
    /// One place gets one error: where the calls of `pair(pair(pair(...`
    /// make a type too large, they do so at one depth and again at
    /// another, and each of those is inside the other.
    fn said_too_large(&self, span: Span) -> bool {
        self.too_large
            .iter()
            .any(|s| s.file == span.file && s.lo <= span.lo && span.hi <= s.hi)
    }

    /// Reports the types that got too large when unknowns were bound in
    /// the code at `at`.
    #[inline]
    pub fn too_large_at(&mut self, at: Span) {
        if self.inf.has_too_large() {
            self.report_too_large(at);
        }
    }

    #[cold]
    fn report_too_large(&mut self, at: Span) {
        for found in self.inf.take_too_large() {
            if self.said_too_large(at) {
                continue;
            }
            let d = match found.place {
                Some(place) => {
                    let (span, what) = self.places[place as usize];
                    if self.said_too_large(span) {
                        continue;
                    }
                    self.too_large.push(span);
                    let mut d = self.cx.too_large(span, what, &found.size);
                    // The note goes before the others.
                    d.notes.insert(
                        0,
                        crate::diag::Note {
                            span: Some(at),
                            text: "a part of the type that was not known becomes known here"
                                .to_string(),
                        },
                    );
                    d
                }
                None => self.cx.too_large(at, Large::Inside, &found.size),
            };
            self.too_large.push(at);
            self.cx.err(d);
        }
    }

    pub fn is_never(&self, ty: &Ty) -> bool {
        *self.inf.head(ty) == Ty::Never
    }

    /// Whether what is expected is the result type of a function that is
    /// written too large (SPEC 16). What is made of a type that was
    /// reported is not reported as well, so what is returned is not asked
    /// for the types that its result type would have given it. (A type
    /// that was given up for its size while the body was checked does the
    /// same where it is met: `Infer::meet_error`.)
    fn written_too_large(&self, why: &Why) -> bool {
        matches!(why, Why::Return(Some(s)) if self.cx.large_written.contains(s))
    }

    pub fn ty(&mut self, t: &ast::TypeExpr) -> Ty {
        let params = self.tparams.clone();
        self.cx.resolve_type(self.m, t, &params)
    }

    pub fn ctx(&mut self) -> &mut FnCtx {
        self.fns.last_mut().expect("inside a function")
    }

    // ---- Functions and scopes ----

    pub fn push_fn(&mut self, id: FnId, ret: Ty, ret_span: Option<Span>, is_lambda: bool) {
        self.fns.push(FnCtx {
            id,
            locals: Vec::new(),
            local_spans: Vec::new(),
            scopes: vec![Vec::new()],
            ret,
            ret_span,
            loops: Vec::new(),
            captures: Vec::new(),
            is_lambda,
        });
    }

    /// Stores the finished function; returns the outer locals it captures.
    pub fn pop_fn(&mut self, body: hir::Expr, params: Vec<Ty>) -> Vec<LocalId> {
        let ctx = self.fns.pop().expect("inside a function");
        let f = &mut self.cx.program.fns[ctx.id.0 as usize];
        f.type_params = self.tparams.clone();
        f.params = params.len() as u32;
        f.param_types = params;
        f.ret = ctx.ret;
        f.locals = ctx.locals;
        f.captures = ctx.captures.iter().map(|(_, inner)| *inner).collect();
        f.body = Some(body);
        self.done.push(ctx.id);
        ctx.captures.iter().map(|(outer, _)| *outer).collect()
    }

    pub fn push_scope(&mut self) {
        self.ctx().scopes.push(Vec::new());
    }

    pub fn pop_scope(&mut self) {
        self.ctx().scopes.pop();
    }

    /// A new local that no name refers to.
    pub fn new_local(&mut self, name: &str, ty: Ty, mutable: bool, span: Span) -> LocalId {
        let ctx = self.ctx();
        ctx.locals.push(hir::Local {
            name: name.to_string(),
            ty,
            mutable,
        });
        ctx.local_spans.push(span);
        LocalId(ctx.locals.len() as u32 - 1)
    }

    /// A new local, in scope under its name from here on.
    pub fn declare(&mut self, name: &str, span: Span, ty: Ty, mutable: bool) -> LocalId {
        let id = self.new_local(name, ty, mutable, span);
        let ctx = self.ctx();
        ctx.scopes
            .last_mut()
            .expect("a scope")
            .push((name.to_string(), id));
        let f = ctx.id;
        self.hovers.push((span, f, id));
        id
    }

    pub fn has_local(&self, name: &str) -> bool {
        for ctx in self.fns.iter().rev() {
            if ctx.scopes.iter().any(|s| s.iter().any(|(n, _)| n == name)) {
                return true;
            }
            if !ctx.is_lambda {
                break;
            }
        }
        false
    }

    /// Finds a local by name. A local of an enclosing function is copied
    /// into the lambda that uses it.
    pub fn lookup(&mut self, name: &str, span: Span) -> Option<LocalId> {
        let id = self.lookup_in(self.fns.len() - 1, name, span)?;
        let ctx = self.ctx();
        let decl = ctx.local_spans[id.0 as usize];
        let f = ctx.id;
        self.cx.info.refs.push((span, decl));
        self.hovers.push((span, f, id));
        Some(id)
    }

    fn lookup_in(&mut self, depth: usize, name: &str, span: Span) -> Option<LocalId> {
        let ctx = &self.fns[depth];
        for scope in ctx.scopes.iter().rev() {
            if let Some((_, id)) = scope.iter().rev().find(|(n, _)| n == name) {
                return Some(*id);
            }
        }
        if !ctx.is_lambda || depth == 0 {
            return None;
        }
        let outer = self.lookup_in(depth - 1, name, span)?;
        if let Some((_, inner)) = self.fns[depth].captures.iter().find(|(o, _)| *o == outer) {
            return Some(*inner);
        }
        let local = &self.fns[depth - 1].locals[outer.0 as usize];
        let (ty, mutable) = (local.ty.clone(), local.mutable);
        let decl = self.fns[depth - 1].local_spans[outer.0 as usize];
        if mutable {
            self.cx.err(Diagnostic::error(span, format!("a lambda cannot use the `var` binding `{name}`"))
                .label("used inside a lambda")
                .note_at(decl, "declared with `var` here")
                .note("a lambda copies the values it uses when it is created, so later changes would be lost")
                .help(format!("copy it to a `let` first (`let current = {name}`), or keep shared state in a struct or a list")));
        }
        let ctx = &mut self.fns[depth];
        ctx.locals.push(hir::Local {
            name: name.to_string(),
            ty,
            mutable: false,
        });
        ctx.local_spans.push(decl);
        let inner = LocalId(ctx.locals.len() as u32 - 1);
        ctx.captures.push((outer, inner));
        Some(inner)
    }

    pub fn local_expr(&mut self, id: LocalId, span: Span) -> hir::Expr {
        let ty = self.ctx().locals[id.0 as usize].ty.clone();
        self.mk(hir::ExprKind::Local(id), ty, span)
    }

    /// Evaluates an expression once: stores it in a new local unless it is
    /// a local already.
    pub fn temp(&mut self, e: hir::Expr, stmts: &mut Vec<hir::Stmt>) -> hir::Expr {
        if matches!(e.kind, hir::ExprKind::Local(_)) {
            return e;
        }
        let id = self.new_local("<temp>", e.ty.clone(), false, e.span);
        let read = self.mk(hir::ExprKind::Local(id), e.ty.clone(), e.span);
        stmts.push(hir::Stmt::Let {
            pat: hir::Pat::Bind(id),
            value: e,
            else_: None,
        });
        read
    }

    // ---- Expected types ----

    pub fn check(&mut self, e: &ast::Expr, expected: &Ty, why: Why) -> hir::Expr {
        let h = self.expr(e, Some(expected));
        self.coerce(h, expected, why)
    }

    /// Accepts `e` where `expected` is wanted, or reports the mismatch.
    pub fn coerce(&mut self, e: hir::Expr, expected: &Ty, why: Why) -> hir::Expr {
        if self.is_never(&e.ty) || self.inf.unify(expected, &e.ty) {
            if self.inf.has_too_large() {
                self.too_large_at(value_span(&e));
            }
            if self.written_too_large(&why) {
                self.inf.lose_all(&e.ty);
            }
            return e;
        }
        self.mismatch(value_span(&e), expected, &e.ty, why);
        hir::Expr { ty: Ty::Error, ..e }
    }

    /// Gives up on the unknown parts of `ty`, after an error that explains
    /// why they could not be worked out.
    pub fn poison(&mut self, ty: &Ty) {
        for v in self.inf.open_in(ty) {
            self.inf.bind(v, Ty::Error);
        }
    }

    pub fn mismatch(&mut self, span: Span, expected: &Ty, found: &Ty, why: Why) {
        // What is expected need not be the type of anything, and so it
        // may be larger than a type can be.
        let (want, got) = (self.inf.shown(expected), self.inf.shown(found));
        let (wanted, given, shown) = self.inf.texts(expected, found);
        let mut d = Diagnostic::error(span, format!("expected `{wanted}`, found `{given}`"))
            .label(format!("this is `{given}`"));
        match why {
            Why::None | Why::Index => {}
            Why::Return(Some(s)) => d = d.note_at(s, "the function's return type"),
            Why::Return(None) if want == Ty::Unit => {
                let id = self.ctx().id.0 as usize;
                d = if self.cx.program.fns[id].name.starts_with("test ") {
                    d.note("a test returns nothing")
                } else {
                    d.note("the function has no `->`, so it returns nothing")
                };
            }
            Why::Return(None) => {}
            Why::Annotation(s) => d = d.note_at(s, "the type written here"),
            Why::Arg { what, def } => {
                d = d.label(format!("this argument is `{given}`"));
                if let Some(s) = def {
                    d = d.note_at(s, format!("{what} is declared here"));
                }
            }
            Why::Field(s) => d = d.note_at(s, "the field is declared here"),
            Why::Elem(s) => {
                d = d.note_at(s, "the elements of a list have one type; the first is here")
            }
            Why::Key(s) => d = d.note_at(s, "the keys of a map have one type; the first is here"),
            Why::Value(s) => {
                d = d.note_at(s, "the values of a map have one type; the first is here")
            }
            Why::Branch(s) => {
                d = d.note_at(
                    s,
                    "the branches of an `if` have one type; the first is here",
                )
            }
            Why::Arm(Some(s)) => {
                d = d.note_at(s, "the arms of a `match` have one type; the first is here")
            }
            Why::Arm(None) => {}
            Why::Assign(Some(s)) => d = d.note_at(s, "the variable got its type here"),
            Why::Assign(None) => {}
            Why::Cond(what) => {
                d = d.note(format!("the condition of {what} is a `Bool`"));
                if matches!(&got, Ty::Adt(id, _, _) if Some(*id) == self.cx.program.lang.option) {
                    let word = if what == "`while`" { "while" } else { "if" };
                    d = d.help(format!(
                        "to test for a value and use it, write `{word} let Some(x) = ...`"
                    ));
                }
            }
            Why::Operand(op) => d = d.note(format!("`{op}` works on `Bool` values")),
        }
        for note in shown {
            d = d.note(note);
        }
        if d.help.is_none()
            && let Some(help) = self.conversion_help(&want, &got)
        {
            d = d.help(help);
        }
        self.cx.err(d);
        self.poison(expected);
        self.poison(found);
    }

    /// Advice for the common ways of getting from one type to another.
    pub fn conversion_help(&self, want: &Ty, got: &Ty) -> Option<String> {
        let option = self.cx.program.lang.option;
        let result = self.cx.program.lang.result;
        let inner = |t: &Ty, adt| match t {
            Ty::Adt(id, _, args) if Some(*id) == adt => args.first().cloned(),
            _ => None,
        };
        if let Some(t) = inner(got, option)
            && t == *want
        {
            return Some("the value may be `None`: handle it with `match` or `if let Some(x) = ...`, give a default with `.unwrap_or(...)`, or pass it up with `?`".to_string());
        }
        if let Some(t) = inner(got, result)
            && t == *want
        {
            return Some(
                "the value may be an error: handle it with `match`, or pass the error up with `?`"
                    .to_string(),
            );
        }
        if let Some(t) = inner(want, option)
            && t == *got
        {
            return Some("wrap the value: `Some(...)`".to_string());
        }
        if let Some(t) = inner(want, result)
            && t == *got
        {
            return Some("wrap the value: `Ok(...)`".to_string());
        }
        Some(
            match (want, got) {
                (Ty::Float, Ty::Int) => "convert it with `.to_float()`",
                (Ty::Int, Ty::Float) => "convert it with `.to_int()`, which drops the fraction; use `.round()` first to round",
                (Ty::Str, Ty::Unit) => return None,
                (Ty::Str, Ty::Int | Ty::Float | Ty::Bool) => "convert it with `str(...)`, or put it in a string: `\"{value}\"`",
                (Ty::Int, Ty::Str) => "parse it with `.to_int()`, which gives an `Int?`",
                (Ty::Float, Ty::Str) => "parse it with `.to_float()`, which gives a `Float?`",
                (Ty::Bool, Ty::Int) => "compare it with a number, for example `x != 0`",
                (Ty::Unit, _) => return None,
                (_, Ty::Unit) => "the expression here produces no value",
                _ => return None,
            }
            .to_string(),
        )
    }

    // ---- Bodies and blocks ----

    /// The body of a function or lambda that returns `ret`.
    pub fn fn_body(&mut self, body: &ast::FnBody, ret: &Ty) -> hir::Expr {
        let ret_span = self.ctx().ret_span;
        let unit = self.shallow(ret) == Ty::Unit;
        match body {
            ast::FnBody::Block(b) if unit => self.block(b, None, true),
            ast::FnBody::Block(b) => {
                let e = self.block(b, Some(ret), false);
                let ends_in_value =
                    matches!(b.stmts.last(), Some(s) if matches!(s.kind, StmtKind::Expr(_)));
                let want = self.shallow(ret);
                if !ends_in_value
                    && self.shallow(&e.ty) == Ty::Unit
                    && !matches!(want, Ty::Var(_) | Ty::Error)
                {
                    let at = Span::new(
                        b.span.file,
                        b.span.hi.saturating_sub(1) as usize,
                        b.span.hi as usize,
                    );
                    let mut d = Diagnostic::error(
                        at,
                        format!(
                            "the function should return `{}`, but its body ends without a value",
                            self.show(ret)
                        ),
                    )
                    .label("the body ends here");
                    if let Some(s) = ret_span {
                        d = d.note_at(s, "the function's return type");
                    }
                    self.cx.err(d.help("end the body with the value to return"));
                    return hir::Expr { ty: Ty::Error, ..e };
                }
                self.coerce(e, ret, Why::Return(ret_span))
            }
            ast::FnBody::Expr(e) if unit => {
                let h = self.stmt_expr(e);
                self.without_value(h)
            }
            ast::FnBody::Expr(e) => self.check(e, ret, Why::Return(ret_span)),
        }
    }

    /// A block. With `discard`, the value of its last expression is dropped
    /// and the block has type `()`.
    pub fn block(&mut self, b: &ast::Block, hint: Option<&Ty>, discard: bool) -> hir::Expr {
        self.push_scope();
        let mut stmts = Vec::new();
        let mut tail = None;
        let mut last_never = false;
        for (i, s) in b.stmts.iter().enumerate() {
            if i + 1 == b.stmts.len()
                && !discard
                && let StmtKind::Expr(e) = &s.kind
            {
                tail = Some(Box::new(self.expr(e, hint)));
                break;
            }
            last_never = self.stmt(s, &mut stmts);
        }
        self.pop_scope();
        let ty = match &tail {
            Some(e) => e.ty.clone(),
            None if last_never => Ty::Never,
            None => Ty::Unit,
        };
        self.mk(hir::ExprKind::Block(stmts, tail), ty, b.span)
    }

    /// The expression as one of type `()`: its value, if it has one, is
    /// dropped. An arm of a `match` that is a statement and the body of a
    /// function without a result are such places; what stands there may
    /// be `n + 1`, and the `match` or the function must not hand that on.
    pub fn without_value(&mut self, h: hir::Expr) -> hir::Expr {
        if matches!(self.shallow(&h.ty), Ty::Unit | Ty::Never) {
            return h;
        }
        let span = h.span;
        self.mk(
            hir::ExprKind::Block(vec![hir::Stmt::Expr(h)], None),
            Ty::Unit,
            span,
        )
    }

    /// An expression whose value is not used.
    pub fn stmt_expr(&mut self, e: &ast::Expr) -> hir::Expr {
        match &e.kind {
            ExprKind::If { .. } => self.if_expr(e, None, true),
            ExprKind::Match { .. } => self.match_expr(e, None, true),
            ExprKind::Block(b) => self.block(b, None, true),
            _ => self.expr(e, None),
        }
    }

    // ---- Statements ----

    /// Checks a statement and appends it to `out`. Returns true if the
    /// statement never finishes.
    fn stmt(&mut self, s: &ast::Stmt, out: &mut Vec<hir::Stmt>) -> bool {
        match &s.kind {
            StmtKind::Error => false,
            StmtKind::Expr(e) => {
                let h = self.stmt_expr(e);
                let never = self.is_never(&h.ty);
                out.push(hir::Stmt::Expr(h));
                never
            }
            StmtKind::Let {
                pat,
                ty,
                value,
                else_block,
            } => {
                let value = match ty {
                    Some(t) => {
                        let want = self.ty(t);
                        let v = self.check(value, &want, Why::Annotation(t.span));
                        hir::Expr { ty: want, ..v }
                    }
                    None => self.expr(value, None),
                };
                let vty = value.ty.clone();
                let mark = self.ctx().scopes.last().expect("a scope").len();
                let hpat = self.pattern(pat, &vty);
                let else_ = match else_block {
                    Some(b) => {
                        // The names of the pattern are not in scope in the block.
                        let saved = self
                            .ctx()
                            .scopes
                            .last_mut()
                            .expect("a scope")
                            .split_off(mark);
                        let e = self.block(b, Some(&Ty::Never), false);
                        self.ctx().scopes.last_mut().expect("a scope").extend(saved);
                        if !matches!(self.shallow(&e.ty), Ty::Never | Ty::Error) {
                            let at = Span::new(
                                b.span.file,
                                b.span.hi.saturating_sub(1) as usize,
                                b.span.hi as usize,
                            );
                            self.cx.err(
                                Diagnostic::error(
                                    at,
                                    "the `else` block of a `let` must not finish",
                                )
                                .label("control reaches the end of the block here")
                                .help("leave with `return`, `break`, `continue` or `panic(...)`"),
                            );
                        }
                        Some(e)
                    }
                    None => {
                        let missing = Space {
                            program: &self.cx.program,
                            infer: &self.inf,
                        }
                        .missing(std::slice::from_ref(&hpat), &vty);
                        if let Some(w) = missing.filter(|_| !self.pat_bad) {
                            self.cx.err(Diagnostic::error(pat.span, "this pattern does not match every value")
                                .label(format!("`{w}` is not matched"))
                                .help("add an `else` block that leaves (`let ... = ... else { return ... }`), or use `match`"));
                        }
                        None
                    }
                };
                out.push(hir::Stmt::Let {
                    pat: hpat,
                    value,
                    else_,
                });
                false
            }
            StmtKind::Var { name, ty, value } => {
                let value = match ty {
                    Some(t) => {
                        let want = self.ty(t);
                        let v = self.check(value, &want, Why::Annotation(t.span));
                        hir::Expr { ty: want, ..v }
                    }
                    None => self.expr(value, None),
                };
                let id = self.declare(&name.name, name.span, value.ty.clone(), true);
                out.push(hir::Stmt::Let {
                    pat: hir::Pat::Bind(id),
                    value,
                    else_: None,
                });
                false
            }
            StmtKind::Assign { target, op, value } => {
                self.assign(s, target, *op, value, out);
                false
            }
            StmtKind::While { cond, body } => {
                let h = self.while_loop(s.span, cond, body);
                let never = self.is_never(&h.ty);
                out.push(hir::Stmt::Expr(h));
                never
            }
            StmtKind::For {
                pat,
                iter,
                range,
                body,
            } => {
                let h = self.for_loop(s.span, pat, iter, range.as_ref(), body);
                out.push(hir::Stmt::Expr(h));
                false
            }
            StmtKind::Break | StmtKind::Continue => {
                let is_break = matches!(s.kind, StmtKind::Break);
                let word = if is_break { "break" } else { "continue" };
                let in_lambda = self.ctx().is_lambda;
                match self.ctx().loops.last_mut() {
                    Some(l) => l.has_break |= is_break,
                    None => {
                        let mut d =
                            Diagnostic::error(s.span, format!("`{word}` outside of a loop"))
                                .label("there is no loop to leave here");
                        if in_lambda {
                            d = d.note("a lambda cannot leave a loop of the function around it; use `return` to leave the lambda");
                        }
                        self.cx.err(d);
                    }
                }
                let kind = if is_break {
                    hir::ExprKind::Break
                } else {
                    hir::ExprKind::Continue
                };
                out.push(hir::Stmt::Expr(self.mk(kind, Ty::Never, s.span)));
                true
            }
            StmtKind::Return(value) => {
                let ret = self.ctx().ret.clone();
                let ret_span = self.ctx().ret_span;
                let value = match value {
                    Some(v) => Some(Box::new(self.check(v, &ret, Why::Return(ret_span)))),
                    None => {
                        if !self.inf.unify(&ret, &Ty::Unit) {
                            let mut d = Diagnostic::error(
                                s.span,
                                format!(
                                    "`return` needs a value: the function returns `{}`",
                                    self.show(&ret)
                                ),
                            )
                            .label("returns nothing");
                            if let Some(rs) = ret_span {
                                d = d.note_at(rs, "the function's return type");
                            }
                            self.cx.err(d);
                        }
                        None
                    }
                };
                out.push(hir::Stmt::Expr(self.mk(
                    hir::ExprKind::Return(value),
                    Ty::Never,
                    s.span,
                )));
                true
            }
            StmtKind::Assert { cond, message } => {
                self.assert(s, cond, message.as_ref(), out);
                false
            }
        }
    }

    fn while_loop(&mut self, span: Span, cond: &ast::Cond, body: &ast::Block) -> hir::Expr {
        match cond {
            ast::Cond::Expr(c) => {
                let always = {
                    let mut inner = c;
                    while let ExprKind::Paren(e) = &inner.kind {
                        inner = e;
                    }
                    matches!(inner.kind, ExprKind::Bool(true))
                };
                let cond = self.check(c, &Ty::Bool, Why::Cond("`while`"));
                self.ctx().loops.push(Loop { has_break: false });
                let body = self.block(body, None, true);
                let l = self.ctx().loops.pop().expect("a loop");
                // `while true` without `break` never finishes.
                let ty = if always && !l.has_break {
                    Ty::Never
                } else {
                    Ty::Unit
                };
                self.mk(
                    hir::ExprKind::While(Box::new(cond), Box::new(body)),
                    ty,
                    span,
                )
            }
            ast::Cond::Let { pat, value } => {
                self.ctx().loops.push(Loop { has_break: false });
                self.push_scope();
                let value = self.expr(value, None);
                let vty = value.ty.clone();
                let hpat = self.pattern(pat, &vty);
                let body = self.block(body, None, true);
                self.pop_scope();
                self.ctx().loops.pop();
                // while true { match value { pat => body, _ => break } }
                let stop = self.mk(hir::ExprKind::Break, Ty::Never, span);
                let arms = vec![
                    hir::Arm {
                        pat: hpat,
                        guard: None,
                        body,
                    },
                    hir::Arm {
                        pat: hir::Pat::Wild,
                        guard: None,
                        body: stop,
                    },
                ];
                let m = self.mk(
                    hir::ExprKind::Match {
                        scrutinee: Box::new(value),
                        arms,
                    },
                    Ty::Unit,
                    span,
                );
                let always = self.mk(hir::ExprKind::Bool(true), Ty::Bool, span);
                self.mk(
                    hir::ExprKind::While(Box::new(always), Box::new(m)),
                    Ty::Unit,
                    span,
                )
            }
        }
    }

    fn for_loop(
        &mut self,
        span: Span,
        pat: &ast::Pattern,
        iter: &ast::Expr,
        range: Option<&ast::RangeEnd>,
        body: &ast::Block,
    ) -> hir::Expr {
        if let Some(r) = range {
            let start = self.check(iter, &Ty::Int, Why::None);
            let end = self.check(&r.end, &Ty::Int, Why::None);
            self.ctx().loops.push(Loop { has_break: false });
            self.push_scope();
            let local = match &pat.kind {
                ast::PatKind::Bind(name) => self.declare(name, pat.span, Ty::Int, false),
                ast::PatKind::Wildcard | ast::PatKind::Error => {
                    self.new_local("_", Ty::Int, false, pat.span)
                }
                _ => {
                    self.cx.err(
                        Diagnostic::error(pat.span, "a loop over a range binds one name")
                            .label("expected a name or `_`")
                            .note("the values of a range are `Int`s"),
                    );
                    self.pattern(pat, &Ty::Error);
                    self.new_local("_", Ty::Int, false, pat.span)
                }
            };
            let body = self.block(body, None, true);
            self.pop_scope();
            self.ctx().loops.pop();
            let kind = hir::ExprKind::ForRange {
                local,
                start: Box::new(start),
                end: Box::new(end),
                inclusive: r.inclusive,
                body: Box::new(body),
            };
            return self.mk(kind, Ty::Unit, span);
        }
        let it = self.expr(iter, None);
        let ity = self.shallow(&it.ty);
        let (list, elem) = match &ity {
            Ty::List(t) => (it, (**t).clone()),
            Ty::Adt(id, _, args) if Some(*id) == self.cx.program.lang.map => {
                // A map is looped over as a list of its entries, taken now.
                let elem = Ty::Tuple(args.clone());
                let lty = Ty::List(Box::new(elem.clone()));
                match self
                    .cx
                    .methods
                    .get(&(super::Head::Adt(*id), "entries".to_string()))
                    .copied()
                {
                    Some(f) => (
                        self.mk(
                            hir::ExprKind::Call {
                                func: f,
                                targs: args.clone(),
                                args: vec![it],
                            },
                            lty,
                            iter.span,
                        ),
                        elem,
                    ),
                    None => (self.error_expr(iter.span), Ty::Error),
                }
            }
            Ty::Error => (it, Ty::Error),
            other => {
                let mut d = Diagnostic::error(
                    iter.span,
                    format!("cannot loop over a value of type `{}`", self.show(other)),
                )
                .label("not a list, a map or a range");
                d = match other {
                    Ty::Str => d.help("loop over its bytes with `.bytes()`, its characters with `.chars()`, or its lines with `.lines()`"),
                    Ty::Int => d.help("to count, loop over a range: `for i in 0..n`"),
                    Ty::Var(_) => d.note("the type of this value is not known yet; a type annotation would help"),
                    Ty::Adt(id, _, _) if Some(*id) == self.cx.program.lang.option => d.help("to use the value inside an option, write `if let Some(x) = ...`"),
                    _ => d,
                };
                self.cx.err(d);
                (self.error_expr(iter.span), Ty::Error)
            }
        };
        self.ctx().loops.push(Loop { has_break: false });
        self.push_scope();
        let hpat = self.pattern(pat, &elem);
        let missing = Space {
            program: &self.cx.program,
            infer: &self.inf,
        }
        .missing(std::slice::from_ref(&hpat), &elem);
        if let Some(w) = missing.filter(|_| !self.pat_bad) {
            self.cx.err(
                Diagnostic::error(
                    pat.span,
                    "the pattern of a `for` loop must match every element",
                )
                .label(format!("`{w}` is not matched"))
                .help("bind the element to a name and use `match` or `if let` in the loop"),
            );
        }
        let body = self.block(body, None, true);
        self.pop_scope();
        self.ctx().loops.pop();
        self.mk(
            hir::ExprKind::ForList {
                pat: hpat,
                list: Box::new(list),
                body: Box::new(body),
            },
            Ty::Unit,
            span,
        )
    }

    fn assert(
        &mut self,
        s: &ast::Stmt,
        cond: &ast::Expr,
        message: Option<&ast::Expr>,
        out: &mut Vec<hir::Stmt>,
    ) {
        let source: String = {
            let text = &self.cx.map.file(cond.span.file).text;
            let piece = text
                .get(cond.span.lo as usize..cond.span.hi as usize)
                .unwrap_or("");
            piece.split_whitespace().collect::<Vec<_>>().join(" ")
        };
        let source = self.mk(
            hir::ExprKind::Str(Rc::from(source.as_bytes())),
            Ty::Str,
            cond.span,
        );
        let is_compare = |op: &BinOp| {
            matches!(
                op,
                BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
            )
        };
        let (test, values) = match &cond.kind {
            ExprKind::Binary { op, lhs, rhs } if is_compare(op) => {
                let h = self.binary(cond, *op, lhs, rhs, None);
                match h.kind {
                    hir::ExprKind::Binary(op, l, r) if !l.ty.is_error() && !r.ty.is_error() => {
                        let l = self.temp(*l, out);
                        let r = self.temp(*r, out);
                        let test = self.mk(
                            hir::ExprKind::Binary(op, Box::new(l.clone()), Box::new(r.clone())),
                            Ty::Bool,
                            cond.span,
                        );
                        (test, Some((l, r)))
                    }
                    kind => (
                        hir::Expr {
                            kind,
                            ty: h.ty,
                            span: h.span,
                        },
                        None,
                    ),
                }
            }
            _ => (self.check(cond, &Ty::Bool, Why::Cond("`assert`")), None),
        };
        let message = match message {
            Some(m) => self.check(m, &Ty::Str, Why::None),
            None => self.mk(hir::ExprKind::Str(Rc::from(&b""[..])), Ty::Str, s.span),
        };
        let fail = match values {
            Some((l, r)) => {
                self.cx
                    .prelude_fn("assert_compare_failed")
                    .map(|f| hir::ExprKind::Call {
                        func: f,
                        targs: vec![l.ty.clone()],
                        args: vec![source, message, l, r],
                    })
            }
            None => self
                .cx
                .prelude_fn("assert_failed")
                .map(|f| hir::ExprKind::Call {
                    func: f,
                    targs: Vec::new(),
                    args: vec![source, message],
                }),
        };
        let Some(fail) = fail else { return };
        let fail = self.mk(fail, Ty::Never, s.span);
        let pass = self.unit(s.span);
        out.push(hir::Stmt::Expr(self.mk(
            hir::ExprKind::If(Box::new(test), Box::new(pass), Box::new(fail)),
            Ty::Unit,
            s.span,
        )));
    }

    // ---- Assignment ----

    fn assign(
        &mut self,
        s: &ast::Stmt,
        target: &ast::Expr,
        op: Option<BinOp>,
        value: &ast::Expr,
        out: &mut Vec<hir::Stmt>,
    ) {
        enum Target {
            Local(LocalId, Ty, Span),
            Field(hir::Expr, u32, Ty),
            Index(hir::Expr, hir::Expr, Ty),
            Map(hir::Expr, hir::Expr, Vec<Ty>),
            Bad,
        }
        let mut inner = target;
        while let ExprKind::Paren(e) = &inner.kind {
            inner = e;
        }
        let place = match &inner.kind {
            ExprKind::Name(name) => match self.lookup(name, inner.span) {
                Some(id) => {
                    let ctx = self.ctx();
                    let local = &ctx.locals[id.0 as usize];
                    let (ty, mutable, decl) = (
                        local.ty.clone(),
                        local.mutable,
                        ctx.local_spans[id.0 as usize],
                    );
                    let captured = ctx.captures.iter().any(|(_, i)| *i == id);
                    if !mutable && !captured {
                        let fn_id = self.ctx().id.0 as usize;
                        let is_param = self.fns.len() == 1
                            && id.0
                                < self
                                    .cx
                                    .sigs
                                    .get(fn_id)
                                    .map_or(0, |sg| sg.params.len() as u32);
                        let d = Diagnostic::error(inner.span, format!("cannot assign to `{name}`"));
                        let d = if is_param {
                            d.label("parameters cannot be assigned")
                                .note_at(decl, "the parameter is declared here")
                                .help(format!(
                                    "copy it to a variable first: `var {name} = {name}`"
                                ))
                        } else {
                            d.label("this binding cannot change")
                                .note_at(decl, "declared here")
                                .help(format!(
                                    "declare it with `var {name} = ...` to assign to it later"
                                ))
                        };
                        self.cx.err(d);
                    }
                    Target::Local(id, ty, decl)
                }
                None => {
                    match self.value_def(name) {
                        Ok(Some(super::ValueDef::Const(_))) => {
                            self.cx.err(
                                Diagnostic::error(
                                    inner.span,
                                    format!("cannot assign to the constant `{name}`"),
                                )
                                .label("constants never change"),
                            );
                        }
                        Ok(Some(super::ValueDef::Fn(_))) => {
                            self.cx.err(
                                Diagnostic::error(
                                    inner.span,
                                    format!("cannot assign to the function `{name}`"),
                                )
                                .label("not a variable"),
                            );
                        }
                        _ => self.unknown_name(name, inner.span),
                    }
                    Target::Bad
                }
            },
            ExprKind::Field { base, name } if self.namespace(base).is_none() => {
                let b = self.expr(base, None);
                match self.field_of(&b, name) {
                    Some((index, ty, mutable, decl)) => {
                        if !mutable {
                            self.cx.err(
                                Diagnostic::error(
                                    name.span,
                                    format!("cannot assign to the field `{}`", name.name),
                                )
                                .label("this field cannot change")
                                .note_at(decl, "declared without `var`")
                                .help(format!(
                                    "declare it as `var {}: ...` in the struct to allow assignment",
                                    name.name
                                )),
                            );
                        }
                        Target::Field(b, index, ty)
                    }
                    None => Target::Bad,
                }
            }
            ExprKind::Index { base, index } => {
                let b = self.expr(base, None);
                match self.shallow(&b.ty) {
                    Ty::List(t) => {
                        let i = self.check(index, &Ty::Int, Why::Index);
                        Target::Index(b, i, *t)
                    }
                    Ty::Adt(id, _, args) if Some(id) == self.cx.program.lang.map => {
                        let k = self.check(index, &args[0], Why::Index);
                        Target::Map(b, k, args)
                    }
                    Ty::Error => {
                        self.expr(index, None);
                        Target::Bad
                    }
                    other => {
                        let mut d = Diagnostic::error(
                            inner.span,
                            format!("cannot assign to an element of a `{}`", self.show(&other)),
                        )
                        .label("not a list or a map");
                        if other == Ty::Str {
                            d = d.note("strings cannot be changed; build a new one, or work on `text.bytes()` and use `Str.from_bytes`");
                        }
                        self.cx.err(d);
                        self.expr(index, None);
                        Target::Bad
                    }
                }
            }
            ExprKind::Error => Target::Bad,
            _ => {
                self.cx.err(Diagnostic::error(inner.span, "cannot assign to this expression")
                    .label("not a variable, a field or an element")
                    .note("the left side of `=` is a `var` binding, a `var` field (`a.b`) or an element (`xs[i]`, `m[key]`)"));
                Target::Bad
            }
        };
        let map_fn = |b: &Self, name: &str| {
            b.cx.program.lang.map.and_then(|id| {
                b.cx.methods
                    .get(&(super::Head::Adt(id), name.to_string()))
                    .copied()
            })
        };
        match place {
            Target::Bad => {
                self.expr(value, None);
            }
            Target::Local(id, ty, decl) => {
                let v = match op {
                    None => self.check(value, &ty, Why::Assign(Some(decl))),
                    Some(op) => {
                        let cur = self.mk(hir::ExprKind::Local(id), ty.clone(), inner.span);
                        let rhs = self.expr(value, Some(&ty));
                        self.arith(op, cur, rhs, s.span)
                    }
                };
                out.push(hir::Stmt::Assign {
                    place: hir::Place::Local(id),
                    value: v,
                });
            }
            Target::Field(b, index, ty) => {
                let v = match op {
                    None => {
                        let v = self.check(value, &ty, Why::Assign(None));
                        out.push(hir::Stmt::Assign {
                            place: hir::Place::Field(b, index),
                            value: v,
                        });
                        return;
                    }
                    Some(op) => {
                        let b = self.temp(b, out);
                        let cur = self.mk(
                            hir::ExprKind::Field(Box::new(b.clone()), index),
                            ty.clone(),
                            inner.span,
                        );
                        let rhs = self.expr(value, Some(&ty));
                        (b, self.arith(op, cur, rhs, s.span))
                    }
                };
                out.push(hir::Stmt::Assign {
                    place: hir::Place::Field(v.0, index),
                    value: v.1,
                });
            }
            Target::Index(b, i, ty) => match op {
                None => {
                    let v = self.check(value, &ty, Why::Assign(None));
                    out.push(hir::Stmt::Assign {
                        place: hir::Place::Index(b, i),
                        value: v,
                    });
                }
                Some(op) => {
                    let b = self.temp(b, out);
                    let i = self.temp(i, out);
                    let cur = self.mk(
                        hir::ExprKind::Index(Box::new(b.clone()), Box::new(i.clone())),
                        ty.clone(),
                        inner.span,
                    );
                    let rhs = self.expr(value, Some(&ty));
                    let v = self.arith(op, cur, rhs, s.span);
                    out.push(hir::Stmt::Assign {
                        place: hir::Place::Index(b, i),
                        value: v,
                    });
                }
            },
            Target::Map(b, k, args) => {
                let (Some(set), Some(at)) = (map_fn(self, "set"), map_fn(self, "at")) else {
                    return;
                };
                let vty = args[1].clone();
                let (b, k, v) = match op {
                    None => {
                        let v = self.check(value, &vty, Why::Assign(None));
                        (b, k, v)
                    }
                    Some(op) => {
                        let b = self.temp(b, out);
                        let k = self.temp(k, out);
                        let cur = self.mk(
                            hir::ExprKind::Call {
                                func: at,
                                targs: args.clone(),
                                args: vec![b.clone(), k.clone()],
                            },
                            vty.clone(),
                            inner.span,
                        );
                        let rhs = self.expr(value, Some(&vty));
                        (b, k, self.arith(op, cur, rhs, s.span))
                    }
                };
                let call = self.mk(
                    hir::ExprKind::Call {
                        func: set,
                        targs: args,
                        args: vec![b, k, v],
                    },
                    Ty::Unit,
                    s.span,
                );
                out.push(hir::Stmt::Expr(call));
            }
        }
    }

    // ---- Finishing ----

    /// Replaces the solved unknowns everywhere and reports those that are
    /// still open.
    fn finish(mut self) {
        // Nothing is left over if every unknown was bound in an expression
        // or a pattern, but nothing may be given up without a message.
        if let Some(first) = self.done.last() {
            let span = self.cx.program.fns[first.0 as usize].span;
            self.too_large_at(span);
        }
        self.inf.shorten();
        for (op, ty, span) in std::mem::take(&mut self.deferred) {
            let t = self.inf.zonk(&ty);
            if matches!(t, Ty::Var(_) | Ty::Error) {
                continue;
            }
            match op {
                DeferredOp::Binary(op) => {
                    self.check_operator(op, &t, span);
                }
                DeferredOp::Neg => {
                    if !matches!(t, Ty::Int | Ty::Float) {
                        self.cx.err(
                            Diagnostic::error(
                                span,
                                format!("`-` cannot be applied to `{}`", text(&t)),
                            )
                            .label("not a number"),
                        );
                    }
                }
            }
        }
        let done = std::mem::take(&mut self.done);
        // Locals first: an unknown type is best reported where the name is
        // declared.
        for id in &done {
            let mut locals = std::mem::take(&mut self.cx.program.fns[id.0 as usize].locals);
            for (i, local) in locals.iter_mut().enumerate() {
                let mut open = Vec::new();
                self.inf.unbound(&local.ty, &mut open);
                // What is not known because the type it is a part of was
                // refused for its size had its error there (SPEC 16).
                if self.inf.excused(&open) {
                    for v in open {
                        self.inf.bind(v, Ty::Error);
                    }
                    continue;
                }
                if !open.is_empty() && !local.name.starts_with('<') {
                    let span = self
                        .hovers
                        .iter()
                        .find(|(_, f, l)| f == id && l.0 as usize == i)
                        .map(|h| h.0);
                    if let Some(span) = span {
                        let mut d = Diagnostic::error(
                            span,
                            format!("cannot tell what type `{}` has", local.name),
                        );
                        // A type that is long is shown where it is not
                        // known, and is no example of what to write.
                        d = match self.inf.whole(&local.ty) {
                            Some(shown) => {
                                let example = shown.replace('_', "Int");
                                d = if shown == "_" {
                                    d.label("nothing says what this is")
                                } else {
                                    d.label(format!("this is a `{shown}`, where `_` is not known"))
                                };
                                d.help(format!(
                                    "write the type, for example `{}: {example}`",
                                    local.name
                                ))
                            }
                            None => {
                                let way = match self.inf.first_open(&local.ty) {
                                    Some(way) if !self.inf.is_too_large(&local.ty) => way,
                                    _ => Vec::new(),
                                };
                                let shown = self.inf.around(&local.ty, &way);
                                d = d.label(format!(
                                    "this is a `{}`, where `_` is not known",
                                    shown.text
                                ));
                                if !way.is_empty() {
                                    d = d.note("the type is long: it is shown at the first place that is not known, with `...` for what is beside it");
                                }
                                if let Some(note) = shown.left_out() {
                                    d = d.note(note);
                                }
                                d.help(format!("write the type after the name `{}`", local.name))
                            }
                        };
                        self.cx.err(d);
                        for v in open {
                            self.inf.bind(v, Ty::Error);
                        }
                    }
                }
            }
            self.cx.program.fns[id.0 as usize].locals = locals;
        }
        for id in &done {
            let f = &mut self.cx.program.fns[id.0 as usize];
            let mut body = f.body.take();
            let mut reports: Vec<Span> = Vec::new();
            let inf = &mut self.inf;
            let mut fix = |ty: &mut Ty, span: Span, reports: &mut Vec<Span>| {
                // Most types have no unknown in them when they are made,
                // and a copy of each of those would be made here for
                // nothing: of the type of a local at every use of it.
                if Infer::is_written_out(ty) {
                    return;
                }
                let mut open = Vec::new();
                inf.unbound(ty, &mut open);
                if !open.is_empty() {
                    if !inf.excused(&open) {
                        reports.push(span);
                    }
                    for v in open {
                        inf.bind(v, Ty::Error);
                    }
                }
                *ty = inf.zonk(ty);
            };
            if let Some(body) = &mut body {
                body.walk_mut(&mut |e| {
                    fix(&mut e.ty, e.span, &mut reports);
                    if let hir::ExprKind::Call { targs, .. } | hir::ExprKind::FnRef { targs, .. } =
                        &mut e.kind
                    {
                        for t in targs {
                            fix(t, e.span, &mut reports);
                        }
                    }
                });
            }
            let f = &mut self.cx.program.fns[id.0 as usize];
            for local in &mut f.locals {
                fix(&mut local.ty, f.span, &mut Vec::new());
            }
            for t in &mut f.param_types {
                fix(t, f.span, &mut Vec::new());
            }
            fix(&mut f.ret, f.span, &mut Vec::new());
            f.body = body;
            for span in reports {
                self.cx.err(Diagnostic::error(span, "cannot tell what type this has")
                    .label("the code around it does not decide its type")
                    .help("give a type where the value is created, for example `let xs: List[Int] = []`"));
            }
        }
        // A local has the same text wherever it is used, and its type is
        // written out for it once.
        let mut texts: HashMap<(FnId, LocalId), String> = HashMap::new();
        for (span, f, local) in std::mem::take(&mut self.hovers) {
            let text = texts.entry((f, local)).or_insert_with(|| {
                let l = &self.cx.program.fns[f.0 as usize].locals[local.0 as usize];
                let word = if l.mutable { "var" } else { "let" };
                format!("{word} {}: {}", l.name, l.ty)
            });
            self.cx.info.hovers.push((span, text.clone()));
        }
    }

    pub fn type_def_name(&self, def: TypeDef) -> String {
        match def {
            TypeDef::Adt(id) => self.cx.adt(id).name.clone(),
            TypeDef::Builtin(b) => format!("{b:?}"),
        }
    }
}
