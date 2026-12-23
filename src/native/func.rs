//! Code for one function.
//!
//! Reference counting follows three rules. A function borrows its arguments
//! and returns a reference the caller owns. A local holds a reference of its
//! own, released when the local is bound again or the function ends (the
//! parameters and the captured values of a lambda are borrowed instead: they
//! never change). And an expression yields either a reference of its own or
//! a borrowed one, which is only valid until the local it was read from
//! changes; whoever keeps it longer takes a reference first.
//!
//! Owned values that are waiting for something else to be evaluated (the
//! first argument of a call while the second is computed) are remembered in
//! `temps`, so that a `return`, `break` or `continue` in between can release
//! them.

use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{
    self, Block, BlockArg, InstBuilder, MemFlagsData, StackSlotData, StackSlotKind, TrapCode, types,
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_module::{DataId, FuncId, Module};

use super::{Gen, counted};
use crate::hir::{
    AdtKind, BinOp, Expr, ExprKind, FnId, Function, Intrinsic, LocalId, Pat, Place, Stmt, UnOp,
};
use crate::source::Span;
use crate::types::Ty;

const I64: types::Type = types::I64;

// The layout of objects; the same numbers as in `runtime/src/obj.rs`.
const FIELDS: i32 = 16;
const ENUM_TAG: i32 = 16;
const ENUM_FIELDS: i32 = 24;
const STR_LEN: i32 = 16;
const STR_BYTES: i64 = 24;
const LIST_LEN: i32 = 16;
const LIST_ITEMS: i32 = 32;
const CLOSURE_CODE: i32 = 16;
const CLOSURE_FIELDS: i32 = 24;
const FIRST_POINTER: i64 = 4096;

/// The value of an expression.
#[derive(Clone, Copy)]
struct Val {
    v: ir::Value,
    /// True if the code that asked for the value now holds a reference
    /// that it must pass on or release.
    owned: bool,
}

struct Loop {
    continue_to: Block,
    break_to: Block,
    /// How many temporaries were alive when the loop began.
    temps: usize,
}

struct Cx<'a, 'p> {
    g: &'a mut Gen<'p>,
    b: FunctionBuilder<'a>,
    f: &'p Function,
    targs: &'a [Ty],
    vars: Vec<Variable>,
    local_tys: Vec<Ty>,
    /// Owned values that are waiting, and whether each may be a variant
    /// without fields rather than a pointer.
    temps: Vec<(ir::Value, bool)>,
    loops: Vec<Loop>,
    exit: Block,
}

pub(super) fn compile_instance(g: &mut Gen, func: FnId, targs: &[Ty], id: FuncId) {
    let program = g.program;
    let f = &program.fns[func.0 as usize];
    let is_lambda = f.name == "<lambda>";
    let mut ctx = g.module.make_context();
    ctx.func.signature = g.signature(f.params as usize + usize::from(is_lambda));
    let mut fbc = FunctionBuilderContext::new();
    {
        let b = FunctionBuilder::new(&mut ctx.func, &mut fbc);
        let mut cx = Cx::new(g, b, f, targs);
        cx.function(is_lambda);
        cx.finish();
    }
    if let Err(e) = g.module.define_function(id, &mut ctx) {
        g.error(format!("`{}`: {e:?}", f.name));
    }
}

/// The function inside the object that a named function is as a value: it
/// takes the object as an extra first argument, like a lambda.
pub(super) fn compile_wrapper(g: &mut Gen, func: FnId, targs: &[Ty], id: FuncId) {
    let program = g.program;
    let f = &program.fns[func.0 as usize];
    let mut ctx = g.module.make_context();
    ctx.func.signature = g.signature(f.params as usize + 1);
    let mut fbc = FunctionBuilderContext::new();
    {
        let b = FunctionBuilder::new(&mut ctx.func, &mut fbc);
        let mut cx = Cx::new(g, b, f, targs);
        let entry = cx.b.create_block();
        cx.b.append_block_params_for_function_params(entry);
        cx.b.switch_to_block(entry);
        let params: Vec<ir::Value> = cx.b.block_params(entry)[1..].to_vec();
        let saved = if f.is_std {
            Some(cx.enter_from_value())
        } else {
            None
        };
        let result = match f.intrinsic {
            Some(which) => cx.intrinsic(which, targs, &params, None),
            None => {
                let callee = cx.g.instance(func, targs.to_vec());
                let callee = cx.g.module.declare_func_in_func(callee, cx.b.func);
                let call = cx.b.ins().call(callee, &params);
                cx.b.inst_results(call)[0]
            }
        };
        if let Some(saved) = saved {
            cx.set_global("tarn_entry", saved);
        }
        cx.b.ins().return_(&[result]);
        cx.finish();
    }
    if let Err(e) = g.module.define_function(id, &mut ctx) {
        g.error(format!("`{}` as a value: {e:?}", f.name));
    }
}

/// True if evaluating `e` can give the local a new value.
fn writes(e: &Expr, id: LocalId) -> bool {
    fn binds(pat: &Pat, id: LocalId) -> bool {
        match pat {
            Pat::Bind(l) => *l == id,
            Pat::Variant { args, .. } => args.iter().any(|p| binds(p, id)),
            Pat::Tuple(items) | Pat::Or(items) => items.iter().any(|p| binds(p, id)),
            Pat::Wild | Pat::Int(_) | Pat::Str(_) | Pat::Bool(_) => false,
        }
    }
    fn walk(e: &Expr, id: LocalId, found: &mut bool) {
        if *found {
            return;
        }
        match &e.kind {
            ExprKind::Block(stmts, _) => {
                for s in stmts {
                    match s {
                        Stmt::Assign {
                            place: Place::Local(l),
                            ..
                        } if *l == id => *found = true,
                        Stmt::Let { pat, .. } if binds(pat, id) => *found = true,
                        _ => {}
                    }
                }
            }
            ExprKind::Match { arms, .. } => *found = arms.iter().any(|a| binds(&a.pat, id)),
            ExprKind::ForRange { local, .. } => *found = *local == id,
            ExprKind::ForList { pat, .. } => *found = binds(pat, id),
            _ => {}
        }
        e.each_child(&mut |c| walk(c, id, found));
    }
    let mut found = false;
    walk(e, id, &mut found);
    found
}

impl<'a, 'p> Cx<'a, 'p> {
    fn new(
        g: &'a mut Gen<'p>,
        b: FunctionBuilder<'a>,
        f: &'p Function,
        targs: &'a [Ty],
    ) -> Cx<'a, 'p> {
        let local_tys = f.locals.iter().map(|l| l.ty.subst(targs)).collect();
        Cx {
            g,
            b,
            f,
            targs,
            vars: Vec::new(),
            local_tys,
            temps: Vec::new(),
            loops: Vec::new(),
            exit: Block::from_u32(0),
        }
    }

    fn finish(self) {
        let config = self.g.module.target_config();
        let mut b = self.b;
        b.seal_all_blocks();
        b.finalize(config);
    }

    // ---- Small helpers ----

    fn ty(&self, t: &Ty) -> Ty {
        t.subst(self.targs)
    }

    fn iconst(&mut self, n: i64) -> ir::Value {
        self.b.ins().iconst(I64, n)
    }

    fn plain(&mut self, n: i64) -> Val {
        Val {
            v: self.iconst(n),
            owned: false,
        }
    }

    fn load(&mut self, base: ir::Value, offset: i32) -> ir::Value {
        self.b
            .ins()
            .load(I64, MemFlagsData::trusted(), base, offset)
    }

    fn store(&mut self, value: ir::Value, base: ir::Value, offset: i32) {
        self.b
            .ins()
            .store(MemFlagsData::trusted(), value, base, offset);
    }

    fn data(&mut self, id: DataId) -> ir::Value {
        let gv = self.g.module.declare_data_in_func(id, self.b.func);
        self.b.ins().symbol_value(I64, gv)
    }

    fn desc(&mut self, ty: &Ty) -> ir::Value {
        let id = self.g.desc(ty);
        self.data(id)
    }

    fn get_global(&mut self, name: &'static str) -> ir::Value {
        let id = self.g.global(name);
        let addr = self.data(id);
        self.load(addr, 0)
    }

    fn set_global(&mut self, name: &'static str, value: ir::Value) {
        let id = self.g.global(name);
        let addr = self.data(id);
        self.store(value, addr, 0);
    }

    /// Calls a function of the runtime library.
    fn rt(&mut self, name: &'static str, args: &[ir::Value]) -> ir::Value {
        let id = self.g.runtime_fn(name, args.len());
        let callee = self.g.module.declare_func_in_func(id, self.b.func);
        let call = self.b.ins().call(callee, args);
        self.b.inst_results(call)[0]
    }

    /// Ends the block with something that never continues, and goes on in
    /// a block that nothing reaches: what is compiled after a `return` is
    /// valid code that never runs.
    fn dead(&mut self) {
        let next = self.b.create_block();
        self.b.switch_to_block(next);
    }

    fn trap(&mut self) {
        self.b.ins().trap(TrapCode::unwrap_user(1));
        self.dead();
    }

    fn jump(&mut self, to: Block, args: &[ir::Value]) {
        let args: Vec<BlockArg> = args.iter().map(|v| BlockArg::Value(*v)).collect();
        self.b.ins().jump(to, &args);
    }

    fn branch(&mut self, cond: ir::Value, then: Block, otherwise: Block) {
        self.b.ins().brif(cond, then, &[], otherwise, &[]);
    }

    fn bool(&mut self, flag: ir::Value) -> ir::Value {
        self.b.ins().uextend(I64, flag)
    }

    fn float(&mut self, bits: ir::Value) -> ir::Value {
        self.b.ins().bitcast(types::F64, MemFlagsData::new(), bits)
    }

    fn bits(&mut self, float: ir::Value) -> ir::Value {
        self.b.ins().bitcast(I64, MemFlagsData::new(), float)
    }

    /// The position of `span` for a message, or 0 in library code, which
    /// reports errors where the program entered the library.
    fn pos(&mut self, span: Span) -> ir::Value {
        let n = if self.f.is_std {
            0
        } else {
            self.g.position(span)
        };
        self.iconst(n)
    }

    /// If `cond` holds, the program stops in the runtime function `name`.
    fn fail_if(
        &mut self,
        cond: ir::Value,
        name: &'static str,
        args: impl FnOnce(&mut Self) -> Vec<ir::Value>,
    ) {
        let bad = self.b.create_block();
        let ok = self.b.create_block();
        self.b.set_cold_block(bad);
        self.branch(cond, bad, ok);
        self.b.switch_to_block(bad);
        let args = args(self);
        self.rt(name, &args);
        self.b.ins().trap(TrapCode::unwrap_user(1));
        self.b.switch_to_block(ok);
    }

    // ---- Reference counting ----

    /// True if a value of this type may be a variant without fields, which
    /// is a small number and not a pointer.
    fn small(&self, ty: &Ty) -> bool {
        match ty {
            Ty::Adt(id, ..) => match &self.g.program.adts[id.0 as usize].kind {
                AdtKind::Enum(variants) => variants.iter().any(|v| v.fields.is_empty()),
                AdtKind::Struct(_) => false,
            },
            _ => false,
        }
    }

    /// True if no value of this type is a pointer, though it is an enum.
    fn all_small(&self, ty: &Ty) -> bool {
        match ty {
            Ty::Adt(id, ..) => match &self.g.program.adts[id.0 as usize].kind {
                AdtKind::Enum(variants) => variants.iter().all(|v| v.fields.is_empty()),
                AdtKind::Struct(_) => false,
            },
            _ => false,
        }
    }

    /// Adds or removes one reference. The common case is done in place;
    /// the last reference, and anything unexpected, goes to the runtime.
    fn count(&mut self, v: ir::Value, may_be_small: bool, up: bool) {
        let done = self.b.create_block();
        if may_be_small {
            let pointer = self.b.create_block();
            let small = self
                .b
                .ins()
                .icmp_imm_s(IntCC::UnsignedLessThan, v, FIRST_POINTER);
            self.branch(small, done, pointer);
            self.b.switch_to_block(pointer);
        }
        let fast = self.b.create_block();
        let slow = self.b.create_block();
        let rc = self.load(v, 0);
        // Adding to a count of zero or less is the use of a freed object;
        // taking the last reference away frees one.
        let limit = if up { 0 } else { 1 };
        let unusual = self
            .b
            .ins()
            .icmp_imm_s(IntCC::SignedLessThanOrEqual, rc, limit);
        self.branch(unusual, slow, fast);
        self.b.switch_to_block(fast);
        let next = self.b.ins().iadd_imm_s(rc, if up { 1 } else { -1 });
        self.store(next, v, 0);
        self.jump(done, &[]);
        self.b.switch_to_block(slow);
        if up {
            self.b.set_cold_block(slow);
        }
        self.rt(if up { "tarn_incref" } else { "tarn_decref" }, &[v]);
        self.jump(done, &[]);
        self.b.switch_to_block(done);
    }

    fn incref(&mut self, v: ir::Value, ty: &Ty) {
        if counted(ty) && !self.all_small(ty) {
            let small = self.small(ty);
            self.count(v, small, true);
        }
    }

    fn decref(&mut self, v: ir::Value, ty: &Ty) {
        if counted(ty) && !self.all_small(ty) {
            let small = self.small(ty);
            self.count(v, small, false);
        }
    }

    /// A reference of the caller's own.
    fn own(&mut self, val: Val, ty: &Ty) -> ir::Value {
        if !val.owned {
            self.incref(val.v, ty);
        }
        val.v
    }

    /// Releases a value nobody wants.
    fn discard(&mut self, val: Val, ty: &Ty) {
        if val.owned {
            self.decref(val.v, ty);
        }
    }

    /// Releases the temporaries above `mark`.
    fn release(&mut self, mark: usize) {
        self.unwind(mark);
        self.temps.truncate(mark);
    }

    /// Releases the temporaries above `mark` on a path that leaves; they
    /// stay alive on the path that goes on.
    fn unwind(&mut self, mark: usize) {
        for i in (mark..self.temps.len()).rev() {
            let (v, small) = self.temps[i];
            self.count(v, small, false);
        }
    }

    fn hold(&mut self, v: ir::Value, ty: &Ty) {
        if counted(ty) && !self.all_small(ty) {
            let small = self.small(ty);
            self.temps.push((v, small));
        }
    }

    /// Evaluates expressions from left to right. Every value stays valid
    /// until `release` of the mark taken before: the owned ones wait as
    /// temporaries, and a borrowed one becomes owned if a later expression
    /// may change the local it was read from.
    fn operands(&mut self, exprs: &[&'p Expr]) -> Vec<ir::Value> {
        self.operand_vals(exprs).iter().map(|val| val.v).collect()
    }

    /// As `operands`; `owned` says that the value waits as a temporary.
    fn operand_vals(&mut self, exprs: &[&'p Expr]) -> Vec<Val> {
        let mut values = Vec::with_capacity(exprs.len());
        for (i, e) in exprs.iter().enumerate() {
            let mut val = self.expr(e);
            let ty = self.ty(&e.ty);
            let kept = counted(&ty) && !self.all_small(&ty);
            if !val.owned
                && kept
                && let ExprKind::Local(id) = &e.kind
                && exprs[i + 1..].iter().any(|later| writes(later, *id))
            {
                self.incref(val.v, &ty);
                val.owned = true;
            }
            val.owned &= kept;
            if val.owned {
                self.hold(val.v, &ty);
            }
            values.push(val);
        }
        values
    }

    /// The same, with every value owned: for values that will be stored.
    /// Storing them is `forget`ting the temporaries.
    fn owned_operands(&mut self, exprs: &[&'p Expr]) -> Vec<ir::Value> {
        let mut values = Vec::with_capacity(exprs.len());
        for e in exprs {
            let val = self.expr(e);
            let ty = self.ty(&e.ty);
            let v = self.own(val, &ty);
            self.hold(v, &ty);
            values.push(v);
        }
        values
    }

    /// The value of `e` as a value of type `want`, owned. The types differ
    /// when a branch never finishes, or when its value is not used.
    fn value_as(&mut self, e: &'p Expr, want: &Ty) -> ir::Value {
        let val = self.expr(e);
        let have = self.ty(&e.ty);
        if counted(want) {
            if counted(&have) {
                self.own(val, &have)
            } else {
                val.v
            }
        } else if counted(&have) {
            self.discard(val, &have);
            self.iconst(0)
        } else {
            val.v
        }
    }

    // ---- The function ----

    fn function(&mut self, is_lambda: bool) {
        let f = self.f;
        let entry = self.b.create_block();
        self.b.append_block_params_for_function_params(entry);
        self.b.switch_to_block(entry);
        let params: Vec<ir::Value> = self.b.block_params(entry).to_vec();
        let zero = self.iconst(0);
        for _ in 0..f.locals.len() {
            let var = self.b.declare_var(I64);
            self.b.def_var(var, zero);
            self.vars.push(var);
        }
        let skip = usize::from(is_lambda);
        for i in 0..f.params as usize {
            self.b.def_var(self.vars[i], params[i + skip]);
        }
        if is_lambda {
            for (i, local) in f.captures.iter().enumerate() {
                let v = self.load(params[0], CLOSURE_FIELDS + 8 * i as i32);
                self.b.def_var(self.vars[local.0 as usize], v);
            }
        }
        // A lambda of the library may be called by the program.
        let saved = if is_lambda && f.is_std {
            Some(self.enter_from_value())
        } else {
            None
        };

        self.exit = self.b.create_block();
        self.b.append_block_param(self.exit, I64);
        let ret = self.ty(&f.ret);
        let result = match (&f.body, f.intrinsic) {
            (_, Some(which)) => {
                let targs = self.targs;
                self.intrinsic(which, targs, &params, None)
            }
            (Some(body), None) => self.value_as(body, &ret),
            (None, None) => {
                self.g.error(format!("`{}` has no code", f.name));
                zero
            }
        };
        self.jump(self.exit, &[result]);

        self.b.switch_to_block(self.exit);
        let result = self.b.block_params(self.exit)[0];
        for i in f.params as usize..f.locals.len() {
            if f.captures.contains(&LocalId(i as u32)) {
                continue;
            }
            let ty = self.local_tys[i].clone();
            if counted(&ty) && !self.all_small(&ty) {
                let v = self.b.use_var(self.vars[i]);
                // A local that was never bound holds 0.
                self.count(v, true, false);
            }
        }
        if let Some(saved) = saved {
            self.set_global("tarn_entry", saved);
        }
        self.b.ins().return_(&[result]);
    }

    /// For a library function called through a function value: if the
    /// program made the call, that call is where errors inside the library
    /// are reported. Returns the entry to restore afterwards.
    fn enter_from_value(&mut self) -> ir::Value {
        let saved = self.get_global("tarn_entry");
        let from = self.get_global("tarn_call_pos");
        let entry = self.b.ins().select(from, from, saved);
        self.set_global("tarn_entry", entry);
        saved
    }

    /// Stops the program if the stack is used up.
    fn check_stack(&mut self, span: Span) {
        let limit = self.get_global("tarn_stack_limit");
        let sp = self.b.ins().get_stack_pointer(I64);
        let over = self.b.ins().icmp(IntCC::UnsignedLessThan, sp, limit);
        self.fail_if(over, "tarn_err_stack", |cx| vec![cx.pos(span)]);
    }

    // ---- Expressions ----

    fn expr(&mut self, e: &'p Expr) -> Val {
        match &e.kind {
            ExprKind::Int(n) => self.plain(*n),
            ExprKind::Float(x) => self.plain(x.to_bits() as i64),
            ExprKind::Bool(x) => self.plain(i64::from(*x)),
            ExprKind::Unit => self.plain(0),
            ExprKind::Str(s) => {
                let id = self.g.string(s);
                Val {
                    v: self.data(id),
                    owned: false,
                }
            }
            ExprKind::Local(id) => Val {
                v: self.b.use_var(self.vars[id.0 as usize]),
                owned: false,
            },
            ExprKind::FnRef { func, targs } => {
                let targs = targs.iter().map(|t| self.ty(t)).collect();
                let id = self.g.fn_value(*func, targs);
                Val {
                    v: self.data(id),
                    owned: false,
                }
            }
            ExprKind::Call { func, targs, args } => {
                let program = self.g.program;
                let callee = &program.fns[func.0 as usize];
                let targs: Vec<Ty> = targs.iter().map(|t| self.ty(t)).collect();
                let mark = self.temps.len();
                let args: Vec<&Expr> = args.iter().collect();
                let values = self.operands(&args);
                let result = match callee.intrinsic {
                    Some(which) => self.intrinsic(which, &targs, &values, Some(e.span)),
                    None => {
                        self.check_stack(e.span);
                        let id = self.g.instance(*func, targs);
                        let target = self.g.module.declare_func_in_func(id, self.b.func);
                        // A call from the program into the library is where
                        // errors inside the library are reported.
                        let saved = if callee.is_std && !self.f.is_std {
                            let saved = self.get_global("tarn_entry");
                            let here = self.pos(e.span);
                            self.set_global("tarn_entry", here);
                            Some(saved)
                        } else {
                            None
                        };
                        let call = self.b.ins().call(target, &values);
                        let result = self.b.inst_results(call)[0];
                        if let Some(saved) = saved {
                            self.set_global("tarn_entry", saved);
                        }
                        result
                    }
                };
                self.release(mark);
                if callee.ret == Ty::Never {
                    self.trap();
                }
                Val {
                    v: result,
                    owned: counted(&self.ty(&e.ty)),
                }
            }
            ExprKind::CallValue { callee, args } => {
                let mark = self.temps.len();
                let mut all: Vec<&Expr> = vec![callee];
                all.extend(args.iter());
                let values = self.operands(&all);
                self.check_stack(e.span);
                let here = self.pos(e.span);
                self.set_global("tarn_call_pos", here);
                let code = self.load(values[0], CLOSURE_CODE);
                let sig = self.g.signature(values.len());
                let sig = self.b.import_signature(sig);
                let call = self.b.ins().call_indirect(sig, code, &values);
                let result = self.b.inst_results(call)[0];
                self.release(mark);
                Val {
                    v: result,
                    owned: counted(&self.ty(&e.ty)),
                }
            }
            ExprKind::Tuple(items) => {
                let ty = self.ty(&e.ty);
                let items: Vec<&Expr> = items.iter().collect();
                self.object(&ty, None, &items, None)
            }
            ExprKind::Struct { fields, .. } => {
                let ty = self.ty(&e.ty);
                let exprs: Vec<&Expr> = fields.iter().map(|(_, e)| e).collect();
                let order: Vec<usize> = fields.iter().map(|(i, _)| *i as usize).collect();
                self.object(&ty, None, &exprs, Some(&order))
            }
            ExprKind::Variant { variant, args, .. } => {
                if args.is_empty() {
                    return self.plain(i64::from(*variant));
                }
                let ty = self.ty(&e.ty);
                let args: Vec<&Expr> = args.iter().collect();
                self.object(&ty, Some(*variant), &args, None)
            }
            ExprKind::List(items) => {
                let ty = self.ty(&e.ty);
                let mark = self.temps.len();
                let exprs: Vec<&Expr> = items.iter().collect();
                let values = self.owned_operands(&exprs);
                let desc = self.desc(&ty);
                let n = self.iconst(values.len() as i64);
                let list = self.rt("tarn_list_new", &[desc, n]);
                if !values.is_empty() {
                    let buffer = self.load(list, LIST_ITEMS);
                    for (i, v) in values.iter().enumerate() {
                        self.store(*v, buffer, 8 * i as i32);
                    }
                    self.store(n, list, LIST_LEN);
                }
                self.temps.truncate(mark);
                Val {
                    v: list,
                    owned: true,
                }
            }
            ExprKind::TupleField(base, index) | ExprKind::Field(base, index) => {
                let base_ty = self.ty(&base.ty);
                let ty = self.ty(&e.ty);
                let object = self.expr(base);
                let v = self.load(object.v, FIELDS + 8 * *index as i32);
                // The object may let go of the value at any time.
                self.incref(v, &ty);
                self.discard(object, &base_ty);
                Val {
                    v,
                    owned: counted(&ty),
                }
            }
            ExprKind::Index(base, index) => {
                let base_ty = self.ty(&base.ty);
                let ty = self.ty(&e.ty);
                let mark = self.temps.len();
                let values = self.operands(&[base, index]);
                let (object, i) = (values[0], values[1]);
                let len = self.load(object, LIST_LEN);
                debug_assert_eq!(LIST_LEN, STR_LEN);
                let outside = self.b.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, i, len);
                let is_str = base_ty == Ty::Str;
                self.fail_if(outside, "tarn_err_index", |cx| {
                    let what = cx.iconst(i64::from(is_str));
                    vec![cx.pos(e.span), i, len, what]
                });
                let v = if is_str {
                    let at = self.b.ins().iadd(object, i);
                    self.b
                        .ins()
                        .uload8(I64, MemFlagsData::trusted(), at, STR_BYTES as i32)
                } else {
                    let buffer = self.load(object, LIST_ITEMS);
                    let offset = self.b.ins().ishl_imm_s(i, 3);
                    let at = self.b.ins().iadd(buffer, offset);
                    let v = self.load(at, 0);
                    self.incref(v, &ty);
                    v
                };
                self.release(mark);
                Val {
                    v,
                    owned: counted(&ty),
                }
            }
            ExprKind::Unary(op, operand) => {
                let x = self.expr(operand).v;
                let v = match (op, self.ty(&operand.ty)) {
                    (UnOp::Neg, Ty::Float) => {
                        let x = self.float(x);
                        let r = self.b.ins().fneg(x);
                        self.bits(r)
                    }
                    (UnOp::Neg, _) => {
                        let least = self.b.ins().icmp_imm_s(IntCC::Equal, x, i64::MIN);
                        self.fail_if(least, "tarn_err_overflow", |cx| {
                            vec![cx.pos(e.span), cx.iconst(1)]
                        });
                        self.b.ins().ineg(x)
                    }
                    (UnOp::Not, _) => self.b.ins().bxor_imm_s(x, 1),
                    (UnOp::BitNot, _) => self.b.ins().bnot(x),
                };
                Val { v, owned: false }
            }
            ExprKind::Binary(op @ (BinOp::And | BinOp::Or), l, r) => {
                let more = self.b.create_block();
                let done = self.b.create_block();
                self.b.append_block_param(done, I64);
                let left = self.expr(l).v;
                let short = BlockArg::Value(left);
                if *op == BinOp::And {
                    self.b.ins().brif(left, more, &[], done, &[short]);
                } else {
                    self.b.ins().brif(left, done, &[short], more, &[]);
                }
                self.b.switch_to_block(more);
                let right = self.expr(r).v;
                self.jump(done, &[right]);
                self.b.switch_to_block(done);
                Val {
                    v: self.b.block_params(done)[0],
                    owned: false,
                }
            }
            ExprKind::Binary(op, l, r) => {
                let operand_ty = self.ty(&l.ty);
                let mark = self.temps.len();
                let values = self.operands(&[l, r]);
                let v = self.binary(*op, &operand_ty, values[0], values[1], e.span);
                self.release(mark);
                Val {
                    v,
                    owned: counted(&self.ty(&e.ty)),
                }
            }
            ExprKind::Concat(parts) => {
                let mark = self.temps.len();
                let exprs: Vec<&Expr> = parts.iter().collect();
                let values = self.operands(&exprs);
                let v = match values.as_slice() {
                    [] => {
                        let id = self.g.string(b"");
                        self.data(id)
                    }
                    [a, b] => self.rt("tarn_str_concat", &[*a, *b]),
                    _ => {
                        let slot = self.b.create_sized_stack_slot(StackSlotData::new(
                            StackSlotKind::ExplicitSlot,
                            8 * values.len() as u32,
                            3,
                        ));
                        for (i, v) in values.iter().enumerate() {
                            self.b.ins().stack_store(I64, *v, slot, 8 * i as i32);
                        }
                        let parts = self.b.ins().stack_addr(I64, slot, 0);
                        let n = self.iconst(values.len() as i64);
                        self.rt("tarn_str_concat_n", &[parts, n])
                    }
                };
                self.release(mark);
                // The text of no pieces is a constant, not a new string.
                Val {
                    v,
                    owned: !values.is_empty(),
                }
            }
            ExprKind::If(cond, then, otherwise) => {
                let ty = self.ty(&e.ty);
                let (yes, no, done) = (
                    self.b.create_block(),
                    self.b.create_block(),
                    self.b.create_block(),
                );
                self.b.append_block_param(done, I64);
                let c = self.expr(cond).v;
                self.branch(c, yes, no);
                for (block, branch) in [(yes, then), (no, otherwise)] {
                    self.b.switch_to_block(block);
                    let v = self.value_as(branch, &ty);
                    self.jump(done, &[v]);
                }
                self.b.switch_to_block(done);
                Val {
                    v: self.b.block_params(done)[0],
                    owned: counted(&ty),
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                let ty = self.ty(&e.ty);
                let subject_ty = self.ty(&scrutinee.ty);
                let mark = self.temps.len();
                let mut subject = self.expr(scrutinee);
                // A guard may change the local the value was read from.
                if !subject.owned && arms.iter().any(|a| a.guard.is_some()) {
                    self.incref(subject.v, &subject_ty);
                    subject.owned = true;
                }
                let done = self.b.create_block();
                self.b.append_block_param(done, I64);
                for arm in arms {
                    if subject.owned {
                        self.hold(subject.v, &subject_ty);
                    }
                    let next = self.b.create_block();
                    self.pattern(&arm.pat, subject.v, &subject_ty, next);
                    if let Some(guard) = &arm.guard {
                        let holds = self.expr(guard).v;
                        let body = self.b.create_block();
                        self.branch(holds, body, next);
                        self.b.switch_to_block(body);
                    }
                    // What the arm uses of the value, it has bound.
                    self.release(mark);
                    let v = self.value_as(&arm.body, &ty);
                    self.jump(done, &[v]);
                    self.b.switch_to_block(next);
                }
                let here = self.pos(e.span);
                self.rt("tarn_err_match", &[here]);
                self.b.ins().trap(TrapCode::unwrap_user(1));
                self.b.switch_to_block(done);
                Val {
                    v: self.b.block_params(done)[0],
                    owned: counted(&ty),
                }
            }
            ExprKind::Block(stmts, tail) => {
                for s in stmts {
                    self.stmt(s);
                }
                match tail {
                    Some(tail) => {
                        let ty = self.ty(&e.ty);
                        let v = self.value_as(tail, &ty);
                        Val {
                            v,
                            owned: counted(&ty),
                        }
                    }
                    None => self.plain(0),
                }
            }
            ExprKind::While(cond, body) => {
                let (head, inside, done) = (
                    self.b.create_block(),
                    self.b.create_block(),
                    self.b.create_block(),
                );
                self.jump(head, &[]);
                self.b.switch_to_block(head);
                let c = self.expr(cond).v;
                self.branch(c, inside, done);
                self.b.switch_to_block(inside);
                self.loop_body(body, head, done);
                self.jump(head, &[]);
                self.b.switch_to_block(done);
                self.plain(0)
            }
            ExprKind::ForRange {
                local,
                start,
                end,
                inclusive,
                body,
            } => {
                let first = self.expr(start).v;
                let end = self.expr(end).v;
                let counter = self.b.declare_var(I64);
                self.b.def_var(counter, first);
                let (head, inside, step, done) = (
                    self.b.create_block(),
                    self.b.create_block(),
                    self.b.create_block(),
                    self.b.create_block(),
                );
                self.jump(head, &[]);
                self.b.switch_to_block(head);
                let i = self.b.use_var(counter);
                let cc = if *inclusive {
                    IntCC::SignedLessThanOrEqual
                } else {
                    IntCC::SignedLessThan
                };
                let more = self.b.ins().icmp(cc, i, end);
                self.branch(more, inside, done);
                self.b.switch_to_block(inside);
                self.b.def_var(self.vars[local.0 as usize], i);
                self.loop_body(body, step, done);
                self.jump(step, &[]);
                self.b.switch_to_block(step);
                let i = self.b.use_var(counter);
                if *inclusive {
                    // The last value may be the largest Int there is.
                    let last = self.b.ins().icmp(IntCC::Equal, i, end);
                    let go_on = self.b.create_block();
                    self.branch(last, done, go_on);
                    self.b.switch_to_block(go_on);
                }
                let next = self.b.ins().iadd_imm_s(i, 1);
                self.b.def_var(counter, next);
                self.jump(head, &[]);
                self.b.switch_to_block(done);
                self.plain(0)
            }
            ExprKind::ForList { pat, list, body } => {
                let list_ty = self.ty(&list.ty);
                let item_ty = match &list_ty {
                    Ty::List(item) => (**item).clone(),
                    _ => Ty::Error,
                };
                // The loop keeps the list it began with, whatever happens
                // to the variable it was read from.
                let mark = self.temps.len();
                let val = self.expr(list);
                let object = self.own(val, &list_ty);
                self.hold(object, &list_ty);
                let counter = self.b.declare_var(I64);
                let zero = self.iconst(0);
                self.b.def_var(counter, zero);
                let (head, inside, step, done) = (
                    self.b.create_block(),
                    self.b.create_block(),
                    self.b.create_block(),
                    self.b.create_block(),
                );
                self.jump(head, &[]);
                self.b.switch_to_block(head);
                let i = self.b.use_var(counter);
                // The list may change while the loop runs: its length is
                // read again before every element.
                let len = self.load(object, LIST_LEN);
                let more = self.b.ins().icmp(IntCC::UnsignedLessThan, i, len);
                self.branch(more, inside, done);
                self.b.switch_to_block(inside);
                let buffer = self.load(object, LIST_ITEMS);
                let offset = self.b.ins().ishl_imm_s(i, 3);
                let at = self.b.ins().iadd(buffer, offset);
                let item = self.load(at, 0);
                let never = self.b.create_block();
                self.pattern(pat, item, &item_ty, never);
                self.loop_body(body, step, done);
                self.jump(step, &[]);
                self.b.switch_to_block(never);
                self.b.ins().trap(TrapCode::unwrap_user(1));
                self.b.switch_to_block(step);
                let i = self.b.use_var(counter);
                let next = self.b.ins().iadd_imm_s(i, 1);
                self.b.def_var(counter, next);
                self.jump(head, &[]);
                self.b.switch_to_block(done);
                self.release(mark);
                self.plain(0)
            }
            ExprKind::Break | ExprKind::Continue => {
                if let Some(l) = self.loops.last() {
                    let to = if matches!(e.kind, ExprKind::Break) {
                        l.break_to
                    } else {
                        l.continue_to
                    };
                    let mark = l.temps;
                    self.unwind(mark);
                    self.jump(to, &[]);
                    self.dead();
                }
                self.plain(0)
            }
            ExprKind::Return(value) => {
                let ret = self.ty(&self.f.ret);
                let v = match value {
                    Some(value) => self.value_as(value, &ret),
                    None => self.iconst(0),
                };
                self.unwind(0);
                self.jump(self.exit, &[v]);
                self.dead();
                self.plain(0)
            }
            ExprKind::Lambda { func, captures } => {
                let captured: Vec<Ty> = captures
                    .iter()
                    .map(|c| self.local_tys[c.0 as usize].clone())
                    .collect();
                let layout = self.g.closure_layout(&captured);
                let layout = self.data(layout);
                let size = self.iconst(i64::from(CLOSURE_FIELDS) + 8 * captures.len() as i64);
                let object = self.rt("tarn_alloc", &[layout, size]);
                let code = self.g.instance(*func, self.targs.to_vec());
                let code = self.g.module.declare_func_in_func(code, self.b.func);
                let code = self.b.ins().func_addr(I64, code);
                self.store(code, object, CLOSURE_CODE);
                for (i, (local, ty)) in captures.iter().zip(&captured).enumerate() {
                    let v = self.b.use_var(self.vars[local.0 as usize]);
                    self.incref(v, ty);
                    self.store(v, object, CLOSURE_FIELDS + 8 * i as i32);
                }
                Val {
                    v: object,
                    owned: true,
                }
            }
        }
    }

    /// A new tuple, struct, or variant with fields. `order`: where each
    /// value goes, if not in the order written.
    fn object(
        &mut self,
        ty: &Ty,
        variant: Option<u32>,
        fields: &[&'p Expr],
        order: Option<&[usize]>,
    ) -> Val {
        let mark = self.temps.len();
        let values = self.owned_operands(fields);
        let desc = self.desc(ty);
        let first = if variant.is_some() {
            ENUM_FIELDS
        } else {
            FIELDS
        };
        let size = self.iconst(i64::from(first) + 8 * values.len() as i64);
        let object = self.rt("tarn_alloc", &[desc, size]);
        if let Some(variant) = variant {
            let tag = self.iconst(i64::from(variant));
            self.store(tag, object, ENUM_TAG);
        }
        for (i, v) in values.iter().enumerate() {
            let slot = order.map_or(i, |o| o[i]);
            self.store(*v, object, first + 8 * slot as i32);
        }
        // The object owns the values now.
        self.temps.truncate(mark);
        Val {
            v: object,
            owned: true,
        }
    }

    fn loop_body(&mut self, body: &'p Expr, continue_to: Block, break_to: Block) {
        self.loops.push(Loop {
            continue_to,
            break_to,
            temps: self.temps.len(),
        });
        let val = self.expr(body);
        let ty = self.ty(&body.ty);
        self.discard(val, &ty);
        self.loops.pop();
    }

    // ---- Statements ----

    /// Gives a local a new value, which must be owned.
    fn bind(&mut self, local: LocalId, v: ir::Value) {
        let var = self.vars[local.0 as usize];
        let ty = self.local_tys[local.0 as usize].clone();
        if counted(&ty) && !self.all_small(&ty) {
            let old = self.b.use_var(var);
            self.b.def_var(var, v);
            self.count(old, true, false);
        } else {
            self.b.def_var(var, v);
        }
    }

    fn stmt(&mut self, s: &'p Stmt) {
        match s {
            Stmt::Expr(e) => {
                let val = self.expr(e);
                let ty = self.ty(&e.ty);
                self.discard(val, &ty);
            }
            Stmt::Let {
                pat: Pat::Bind(local),
                value,
                ..
            } => {
                let ty = self.local_tys[local.0 as usize].clone();
                let v = self.value_as(value, &ty);
                self.bind(*local, v);
            }
            Stmt::Let { pat, value, else_ } => {
                let ty = self.ty(&value.ty);
                let mark = self.temps.len();
                let val = self.expr(value);
                if val.owned {
                    self.hold(val.v, &ty);
                }
                let (differs, done) = (self.b.create_block(), self.b.create_block());
                self.pattern(pat, val.v, &ty, differs);
                self.release(mark);
                self.jump(done, &[]);
                self.b.switch_to_block(differs);
                match else_ {
                    Some(otherwise) => {
                        self.discard(val, &ty);
                        // The block cannot finish: it returns, breaks or
                        // stops the program.
                        let val = self.expr(otherwise);
                        let ty = self.ty(&otherwise.ty);
                        self.discard(val, &ty);
                        self.jump(done, &[]);
                    }
                    None => {
                        self.b.ins().trap(TrapCode::unwrap_user(1));
                    }
                }
                self.b.switch_to_block(done);
            }
            Stmt::Assign { place, value } => match place {
                Place::Local(local) => {
                    let ty = self.local_tys[local.0 as usize].clone();
                    let v = self.value_as(value, &ty);
                    self.bind(*local, v);
                }
                Place::Field(object, index) => {
                    let ty = self.ty(&value.ty);
                    let mark = self.temps.len();
                    let values = self.operand_vals(&[object, value]);
                    let target = values[0].v;
                    let new = self.stored(values[1], &ty);
                    let offset = FIELDS + 8 * *index as i32;
                    let old = self.load(target, offset);
                    self.store(new, target, offset);
                    self.decref(old, &ty);
                    self.release(mark);
                }
                Place::Index(list, index) => {
                    let ty = self.ty(&value.ty);
                    let mark = self.temps.len();
                    let values = self.operand_vals(&[list, index, value]);
                    let (target, i) = (values[0].v, values[1].v);
                    let len = self.load(target, LIST_LEN);
                    let outside = self.b.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, i, len);
                    self.fail_if(outside, "tarn_err_index", |cx| {
                        let what = cx.iconst(0);
                        vec![cx.pos(list.span), i, len, what]
                    });
                    let new = self.stored(values[2], &ty);
                    let buffer = self.load(target, LIST_ITEMS);
                    let offset = self.b.ins().ishl_imm_s(i, 3);
                    let at = self.b.ins().iadd(buffer, offset);
                    let old = self.load(at, 0);
                    self.store(new, at, 0);
                    self.decref(old, &ty);
                    self.release(mark);
                }
            },
        }
    }

    /// The last of some operands as a reference to store: taken from the
    /// temporaries if it waits there, a new reference if it is borrowed.
    fn stored(&mut self, val: Val, ty: &Ty) -> ir::Value {
        if val.owned {
            self.temps.pop();
        } else {
            self.incref(val.v, ty);
        }
        val.v
    }

    // ---- Patterns ----

    /// Goes on if `v` fits the pattern, binding its names; jumps to
    /// `differs` otherwise. `v` is only looked at: what is bound gets a
    /// reference of its own.
    fn pattern(&mut self, pat: &'p Pat, v: ir::Value, ty: &Ty, differs: Block) {
        let check = |cx: &mut Self, fits: ir::Value| {
            let next = cx.b.create_block();
            cx.branch(fits, next, differs);
            cx.b.switch_to_block(next);
        };
        match pat {
            Pat::Wild => {}
            Pat::Bind(local) => {
                self.incref(v, ty);
                self.bind(*local, v);
            }
            Pat::Int(n) => {
                let fits = self.b.ins().icmp_imm_s(IntCC::Equal, v, *n);
                check(self, fits);
            }
            Pat::Bool(x) => {
                let fits = self.b.ins().icmp_imm_s(IntCC::Equal, v, i64::from(*x));
                check(self, fits);
            }
            Pat::Str(s) => {
                let id = self.g.string(s);
                let text = self.data(id);
                let fits = self.rt("tarn_str_eq", &[v, text]);
                check(self, fits);
            }
            Pat::Variant { variant, args, .. } => {
                let fields = self.g.variant_fields(ty, *variant);
                if fields.is_empty() {
                    let fits = self
                        .b
                        .ins()
                        .icmp_imm_s(IntCC::Equal, v, i64::from(*variant));
                    check(self, fits);
                    return;
                }
                if self.small(ty) {
                    let pointer = self.b.ins().icmp_imm_s(
                        IntCC::UnsignedGreaterThanOrEqual,
                        v,
                        FIRST_POINTER,
                    );
                    check(self, pointer);
                }
                let tag = self.load(v, ENUM_TAG);
                let fits = self
                    .b
                    .ins()
                    .icmp_imm_s(IntCC::Equal, tag, i64::from(*variant));
                check(self, fits);
                for (i, (arg, field)) in args.iter().zip(&fields).enumerate() {
                    if matches!(arg, Pat::Wild) {
                        continue;
                    }
                    let part = self.load(v, ENUM_FIELDS + 8 * i as i32);
                    self.pattern(arg, part, field, differs);
                }
            }
            Pat::Tuple(items) => {
                let fields = self.g.struct_fields(ty);
                for (i, (item, field)) in items.iter().zip(&fields).enumerate() {
                    if matches!(item, Pat::Wild) {
                        continue;
                    }
                    let part = self.load(v, FIELDS + 8 * i as i32);
                    self.pattern(item, part, field, differs);
                }
            }
            Pat::Or(alternatives) => {
                let fits = self.b.create_block();
                for (i, alternative) in alternatives.iter().enumerate() {
                    if i + 1 == alternatives.len() {
                        self.pattern(alternative, v, ty, differs);
                        self.jump(fits, &[]);
                    } else {
                        let next = self.b.create_block();
                        self.pattern(alternative, v, ty, next);
                        self.jump(fits, &[]);
                        self.b.switch_to_block(next);
                    }
                }
                if alternatives.is_empty() {
                    self.jump(differs, &[]);
                }
                self.b.switch_to_block(fits);
            }
        }
    }

    // ---- Operators ----

    fn binary(&mut self, op: BinOp, ty: &Ty, x: ir::Value, y: ir::Value, span: Span) -> ir::Value {
        if matches!(
            op,
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
        ) {
            return self.compare(op, ty, x, y, span);
        }
        match ty {
            Ty::Float => {
                if op == BinOp::Rem {
                    return self.rt("tarn_float_rem", &[x, y]);
                }
                let (x, y) = (self.float(x), self.float(y));
                let r = match op {
                    BinOp::Add => self.b.ins().fadd(x, y),
                    BinOp::Sub => self.b.ins().fsub(x, y),
                    BinOp::Mul => self.b.ins().fmul(x, y),
                    _ => self.b.ins().fdiv(x, y),
                };
                self.bits(r)
            }
            Ty::Str => self.rt("tarn_str_concat", &[x, y]),
            _ => match op {
                BinOp::Add | BinOp::Sub | BinOp::Mul => {
                    let (r, overflow) = match op {
                        BinOp::Add => self.b.ins().sadd_overflow(x, y),
                        BinOp::Sub => self.b.ins().ssub_overflow(x, y),
                        _ => self.b.ins().smul_overflow(x, y),
                    };
                    let code = match op {
                        BinOp::Add => 0,
                        BinOp::Sub => 1,
                        _ => 2,
                    };
                    self.fail_if(overflow, "tarn_err_overflow", |cx| {
                        vec![cx.pos(span), cx.iconst(code)]
                    });
                    r
                }
                BinOp::Div | BinOp::Rem => {
                    let zero = self.b.ins().icmp_imm_s(IntCC::Equal, y, 0);
                    self.fail_if(zero, "tarn_err_div", |cx| vec![cx.pos(span)]);
                    // The one quotient that does not fit: the least Int by -1.
                    let least = self.b.ins().icmp_imm_s(IntCC::Equal, x, i64::MIN);
                    let minus_one = self.b.ins().icmp_imm_s(IntCC::Equal, y, -1);
                    let both = self.b.ins().band(least, minus_one);
                    let code = if op == BinOp::Div { 3 } else { 4 };
                    self.fail_if(both, "tarn_err_overflow", |cx| {
                        vec![cx.pos(span), cx.iconst(code)]
                    });
                    if op == BinOp::Div {
                        self.b.ins().sdiv(x, y)
                    } else {
                        self.b.ins().srem(x, y)
                    }
                }
                BinOp::Shl | BinOp::Shr => {
                    let outside = self.b.ins().icmp_imm_s(IntCC::UnsignedGreaterThan, y, 63);
                    self.fail_if(outside, "tarn_err_shift", |cx| vec![cx.pos(span), y]);
                    if op == BinOp::Shl {
                        self.b.ins().ishl(x, y)
                    } else {
                        self.b.ins().sshr(x, y)
                    }
                }
                BinOp::BitAnd => self.b.ins().band(x, y),
                BinOp::BitOr => self.b.ins().bor(x, y),
                _ => self.b.ins().bxor(x, y),
            },
        }
    }

    fn compare(&mut self, op: BinOp, ty: &Ty, x: ir::Value, y: ir::Value, span: Span) -> ir::Value {
        let cc = match op {
            BinOp::Eq => IntCC::Equal,
            BinOp::Ne => IntCC::NotEqual,
            BinOp::Lt => IntCC::SignedLessThan,
            BinOp::Le => IntCC::SignedLessThanOrEqual,
            BinOp::Gt => IntCC::SignedGreaterThan,
            _ => IntCC::SignedGreaterThanOrEqual,
        };
        let equality = matches!(op, BinOp::Eq | BinOp::Ne);
        let flag = match ty {
            Ty::Int | Ty::Bool | Ty::Unit | Ty::Never => self.b.ins().icmp(cc, x, y),
            _ if self.all_small(ty) => self.b.ins().icmp(cc, x, y),
            // Floats compare by the IEEE rules: every comparison with NaN
            // is false, except `!=`.
            Ty::Float => {
                let cc = match op {
                    BinOp::Eq => FloatCC::Equal,
                    BinOp::Ne => FloatCC::NotEqual,
                    BinOp::Lt => FloatCC::LessThan,
                    BinOp::Le => FloatCC::LessThanOrEqual,
                    BinOp::Gt => FloatCC::GreaterThan,
                    _ => FloatCC::GreaterThanOrEqual,
                };
                let (x, y) = (self.float(x), self.float(y));
                self.b.ins().fcmp(cc, x, y)
            }
            Ty::Str if equality => {
                let same = self.rt("tarn_str_eq", &[x, y]);
                let want = i64::from(op == BinOp::Eq);
                self.b.ins().icmp_imm_s(IntCC::Equal, same, want)
            }
            Ty::Str => {
                let order = self.rt("tarn_str_cmp", &[x, y]);
                self.b.ins().icmp_imm_s(cc, order, 0)
            }
            _ => {
                let desc = self.desc(ty);
                let here = self.pos(span);
                if equality {
                    let same = self.rt("tarn_eq", &[desc, x, y, here]);
                    let want = i64::from(op == BinOp::Eq);
                    self.b.ins().icmp_imm_s(IntCC::Equal, same, want)
                } else {
                    let order = self.rt("tarn_cmp", &[desc, x, y, here]);
                    self.b.ins().icmp_imm_s(cc, order, 0)
                }
            }
        };
        self.bool(flag)
    }

    // ---- Functions the backends implement ----

    /// The result is owned; the arguments are only looked at. `span`: the
    /// call, if the code being compiled made it; errors of an intrinsic
    /// reached in another way are reported where the library was entered.
    fn intrinsic(
        &mut self,
        which: Intrinsic,
        targs: &[Ty],
        a: &[ir::Value],
        span: Option<Span>,
    ) -> ir::Value {
        use Intrinsic::*;
        let pos = |cx: &mut Self| match span {
            Some(span) => cx.pos(span),
            None => cx.iconst(0),
        };
        let unit = |cx: &mut Self, name: &'static str, args: &[ir::Value]| {
            cx.rt(name, args);
            cx.iconst(0)
        };
        let float1 = |cx: &mut Self, name: &'static str| cx.rt(name, &[a[0]]);
        match which {
            Panic => {
                let here = pos(self);
                self.rt("tarn_panic", &[here, a[0]]);
                self.trap();
                self.iconst(0)
            }
            Str | Repr => {
                let ty = &targs[0];
                // A string is its own text: no copy.
                if which == Str && *ty == Ty::Str {
                    self.incref(a[0], ty);
                    return a[0];
                }
                let desc = self.desc(ty);
                let quoted = self.iconst(i64::from(which == Repr));
                let here = pos(self);
                self.rt("tarn_text", &[desc, a[0], quoted, here])
            }
            Same => {
                // What cannot change has no identity: strings are compared
                // by their bytes, tuples and enum values part by part.
                // Everything else is a number, or the address of an object.
                let ty = &targs[0];
                let parts = match ty {
                    Ty::Tuple(_) => true,
                    Ty::Adt(id, ..) => match &self.g.program.adts[id.0 as usize].kind {
                        AdtKind::Enum(variants) => variants.iter().any(|v| !v.fields.is_empty()),
                        AdtKind::Struct(_) => false,
                    },
                    _ => false,
                };
                if *ty == Ty::Str {
                    self.rt("tarn_str_eq", &[a[0], a[1]])
                } else if parts {
                    let desc = self.desc(ty);
                    let here = pos(self);
                    self.rt("tarn_same", &[desc, a[0], a[1], here])
                } else {
                    let same = self.b.ins().icmp(IntCC::Equal, a[0], a[1]);
                    self.bool(same)
                }
            }
            Hash => {
                let desc = self.desc(&targs[0]);
                let here = pos(self);
                self.rt("tarn_hash", &[desc, a[0], here])
            }
            Caller => self.rt("tarn_caller", &[]),

            IntToFloat => {
                let x = self.b.ins().fcvt_from_sint(types::F64, a[0]);
                self.bits(x)
            }
            WrapAdd => self.b.ins().iadd(a[0], a[1]),
            WrapSub => self.b.ins().isub(a[0], a[1]),
            WrapMul => self.b.ins().imul(a[0], a[1]),

            FloatAbs => {
                let x = self.float(a[0]);
                let r = self.b.ins().fabs(x);
                self.bits(r)
            }
            FloatSqrt => {
                let x = self.float(a[0]);
                let r = self.b.ins().sqrt(x);
                self.bits(r)
            }
            FloatFloor => float1(self, "tarn_float_floor"),
            FloatCeil => float1(self, "tarn_float_ceil"),
            FloatRound => float1(self, "tarn_float_round"),
            FloatTrunc => float1(self, "tarn_float_trunc"),
            FloatExp => float1(self, "tarn_float_exp"),
            FloatLn => float1(self, "tarn_float_ln"),
            FloatSin => float1(self, "tarn_float_sin"),
            FloatCos => float1(self, "tarn_float_cos"),
            FloatPow => self.rt("tarn_float_pow", &[a[0], a[1]]),
            // The caller has checked the range; out of it, the nearest Int.
            FloatToIntRaw => {
                let x = self.float(a[0]);
                self.b.ins().fcvt_to_sint_sat(I64, x)
            }
            FloatFixedRaw => self.rt("tarn_float_fixed", &[a[0], a[1]]),

            StrLen => self.load(a[0], STR_LEN),
            StrSub => self.rt("tarn_str_sub", &[a[0], a[1], a[2]]),
            StrPack => self.rt("tarn_str_pack", &[a[0]]),
            StrConcatAll => self.rt("tarn_str_concat_all", &[a[0]]),
            StrParseFloatRaw => self.rt("tarn_str_parse_float", &[a[0]]),
            StrFind => self.rt("tarn_str_find", &[a[0], a[1], a[2]]),

            ListLen => self.load(a[0], LIST_LEN),
            ListPush => unit(self, "tarn_list_push", &[a[0], a[1]]),
            ListTakeLast => self.rt("tarn_list_take_last", &[a[0]]),
            ListTruncate => unit(self, "tarn_list_truncate", &[a[0], a[1]]),

            SysWrite => unit(self, "tarn_sys_write", &[a[0], a[1]]),
            SysFlush => unit(self, "tarn_sys_flush", &[]),
            SysRead => self.rt("tarn_sys_read", &[]),
            SysErrno => self.rt("tarn_sys_errno", &[]),
            // Each takes the directories the file system is restricted
            // to and the path (`runtime/src/fs.rs`).
            FsRead => self.rt("tarn_fs_read", &[a[0], a[1]]),
            FsWrite => unit(self, "tarn_fs_write", &[a[0], a[1], a[2], a[3]]),
            FsKind => self.rt("tarn_fs_kind", &[a[0], a[1]]),
            FsList => {
                let desc = self.desc(&Ty::List(Box::new(Ty::Str)));
                self.rt("tarn_fs_list", &[desc, a[0], a[1]])
            }
            FsMkdir => unit(self, "tarn_fs_mkdir", &[a[0], a[1]]),
            FsRemove => unit(self, "tarn_fs_remove", &[a[0], a[1]]),
            ProcRun => self.rt("tarn_proc_run", &[a[0], a[1]]),
            ProcOut => self.rt("tarn_proc_out", &[]),
            ProcErr => self.rt("tarn_proc_err", &[]),
            ClockNow => self.rt("tarn_clock_now", &[]),
            ClockSleep => unit(self, "tarn_clock_sleep", &[a[0]]),
            EnvGet => self.rt("tarn_env_get", &[a[0]]),
            ArgCount => self.rt("tarn_arg_count", &[]),
            ArgAt => self.rt("tarn_arg_at", &[a[0]]),
        }
    }
}
