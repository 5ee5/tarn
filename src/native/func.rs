//! Code for one function.
//!
//! A value is its words: one for a number or the address of an object,
//! several for a tuple or enum that is laid flat (`docs/VALUES.md`). The
//! words of a parameter, a local, a field or an element of a list lie one
//! after the other.
//!
//! Reference counting follows three rules. A function borrows its arguments
//! and returns a reference the caller owns. A local holds a reference of its
//! own, released when the local is bound again or the function ends (the
//! parameters and the captured values of a lambda are borrowed instead: they
//! never change). And an expression yields either a reference of its own or
//! a borrowed one, which is only valid until the local it was read from
//! changes; whoever keeps it longer takes a reference first. For a flat
//! value "a reference" is one to each of its parts that is counted: both
//! strings of a `(Str, Str)`, the payload of a `Some`.
//!
//! A value read out of an object (`xs[i]`, `p.name`) is a reference of its
//! own, because the object may let go of it. Where it provably cannot while
//! the value is in use, the value is borrowed from the object instead: as an
//! operand that is used at once (`peek`), and as a local that is never
//! bound again in a block that changes no object (`find_borrows`). What
//! "provably" means is in `quiet.rs`.
//!
//! Owned values that are waiting for something else to be evaluated (the
//! first argument of a call while the second is computed) are remembered in
//! `temps`, so that a `return`, `break` or `continue` in between can release
//! them.

use std::collections::HashSet;

use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{
    self, Block, BlockArg, InstBuilder, MemFlagsData, StackSlotData, StackSlotKind, TrapCode, types,
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_module::{DataId, FuncId, Module};

use super::{Class, Gen, Shape, Unit};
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
/// The most tests and count operations that copying or dropping one value
/// of a flat enum may take in line; beyond it, the runtime does it.
const INLINE_COUNTS: usize = 8;

/// The words of a value.
type Words = Vec<ir::Value>;

/// The value of an expression.
#[derive(Clone)]
struct Val {
    w: Words,
    /// True if the code that asked for the value now holds a reference
    /// that it must pass on or release.
    owned: bool,
}

impl Val {
    /// The word of a value that is one word.
    fn v(&self) -> ir::Value {
        self.w[0]
    }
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
    /// The variables of each local, one for each of its words.
    vars: Vec<Vec<Variable>>,
    local_tys: Vec<Ty>,
    /// Owned values that are waiting, with their types.
    temps: Vec<(Words, Ty)>,
    /// The locals that hold a value an object holds, without a reference
    /// of their own (`find_borrows`).
    borrows: Vec<bool>,
    /// The pieces of the stack that `spill` writes to.
    spills: [Option<ir::StackSlot>; 3],
    loops: Vec<Loop>,
    exit: Block,
    /// The functions called by name without the position of the call in
    /// `tarn_call_pos`: right as long as none of them is entered through a
    /// check of its own (`Gen::deep`).
    unnoted: Vec<FuncId>,
}

/// Compiles an instance. The code is kept, not yet written to the object
/// file: `Gen::drain` may ask for it again.
pub(super) fn compile_instance(g: &mut Gen, func: FnId, targs: &[Ty], id: FuncId) -> Option<Unit> {
    let program = g.program;
    let f = &program.fns[func.0 as usize];
    let is_lambda = f.name == "<lambda>";
    let mut ctx = g.module.make_context();
    ctx.func.signature = g.signature_of_instance(func, targs, is_lambda);
    let mut fbc = FunctionBuilderContext::new();
    let unnoted = {
        let b = FunctionBuilder::new(&mut ctx.func, &mut fbc);
        let mut cx = Cx::new(g, b, f, targs);
        cx.function(is_lambda);
        cx.finish()
    };
    let again = Some((func, targs.to_vec()));
    g.compiled(id, &mut ctx, &f.name, again, unnoted)
}

/// The function inside the object that a named function is as a value: it
/// takes the object as an extra first argument, like a lambda.
pub(super) fn compile_wrapper(g: &mut Gen, func: FnId, targs: &[Ty], id: FuncId) -> Option<Unit> {
    let program = g.program;
    let f = &program.fns[func.0 as usize];
    let mut ctx = g.module.make_context();
    ctx.func.signature = g.signature_of_instance(func, targs, true);
    let mut fbc = FunctionBuilderContext::new();
    {
        let b = FunctionBuilder::new(&mut ctx.func, &mut fbc);
        let mut cx = Cx::new(g, b, f, targs);
        let entry = cx.b.create_block();
        cx.b.append_block_params_for_function_params(entry);
        cx.b.switch_to_block(entry);
        let params: Words = cx.b.block_params(entry)[1..].to_vec();
        let saved = if f.is_std {
            Some(cx.enter_from_value())
        } else {
            None
        };
        let result = match f.intrinsic {
            Some(which) => {
                let args = cx.parameters(&params);
                cx.intrinsic(which, targs, &args, None)
            }
            None => {
                // No check of the stack and no position: the call of the
                // value made the one and noted the other, and the frame of
                // this function is counted in what a check leaves free
                // (`LARGEST_FRAME`).
                let callee = cx.g.instance(func, targs.to_vec());
                let callee = cx.g.module.declare_func_in_func(callee, cx.b.func);
                let call = cx.b.ins().call(callee, &params);
                cx.b.inst_results(call).to_vec()
            }
        };
        if let Some(saved) = saved {
            cx.set_global("tarn_entry", saved);
        }
        cx.b.ins().return_(&result);
        cx.finish();
    }
    let name = format!("{} as a value", f.name);
    g.compiled(id, &mut ctx, &name, None, Vec::new())
}

/// Calls `found` with every local that evaluating `e` can give a new value.
fn each_write(e: &Expr, found: &mut dyn FnMut(LocalId)) {
    fn binds(pat: &Pat, found: &mut dyn FnMut(LocalId)) {
        match pat {
            Pat::Bind(l) => found(*l),
            Pat::Variant { args, .. } => args.iter().for_each(|p| binds(p, found)),
            Pat::Tuple(items) | Pat::Or(items) => items.iter().for_each(|p| binds(p, found)),
            Pat::Wild | Pat::Int(_) | Pat::Str(_) | Pat::Bool(_) => {}
        }
    }
    match &e.kind {
        ExprKind::Block(stmts, _) => {
            for s in stmts {
                match s {
                    Stmt::Assign {
                        place: Place::Local(l),
                        ..
                    } => found(*l),
                    Stmt::Let { pat, .. } => binds(pat, found),
                    _ => {}
                }
            }
        }
        ExprKind::Match { arms, .. } => arms.iter().for_each(|a| binds(&a.pat, found)),
        ExprKind::ForRange { local, .. } => found(*local),
        ExprKind::ForList { pat, .. } => binds(pat, found),
        _ => {}
    }
    e.each_child(&mut |c| each_write(c, found));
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
            borrows: vec![false; f.locals.len()],
            spills: [None; 3],
            loops: Vec::new(),
            exit: Block::from_u32(0),
            unnoted: Vec::new(),
        }
    }

    /// Ends the function and returns `unnoted`.
    fn finish(self) -> Vec<FuncId> {
        let config = self.g.module.target_config();
        let mut b = self.b;
        b.seal_all_blocks();
        b.finalize(config);
        let mut unnoted = self.unnoted;
        unnoted.sort_unstable();
        unnoted.dedup();
        unnoted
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
            w: vec![self.iconst(n)],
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

    // ---- Words ----

    fn size(&mut self, ty: &Ty) -> usize {
        self.g.size(ty)
    }

    /// True if a value of the type holds references that are counted.
    fn refs(&mut self, ty: &Ty) -> bool {
        self.g.layout(ty).refs
    }

    /// True if a value of the type lies flat in several words.
    fn flat(&mut self, ty: &Ty) -> bool {
        self.g.layout(ty).words > 1
    }

    fn one(&self, v: ir::Value, owned: bool) -> Val {
        Val { w: vec![v], owned }
    }

    fn zeros(&mut self, n: usize) -> Words {
        (0..n).map(|_| self.iconst(0)).collect()
    }

    /// The words as a value of `n` words. They are that many, except where
    /// an expression that never finishes stands for a value of any type:
    /// what comes after it is never run, but it is compiled.
    fn fit(&mut self, w: Words, n: usize) -> Words {
        if w.len() == n { w } else { self.zeros(n) }
    }

    fn load_words(&mut self, base: ir::Value, offset: i32, n: usize) -> Words {
        (0..n)
            .map(|i| self.load(base, offset + 8 * i as i32))
            .collect()
    }

    fn store_words(&mut self, w: &[ir::Value], base: ir::Value, offset: i32) {
        for (i, v) in w.iter().enumerate() {
            self.store(*v, base, offset + 8 * i as i32);
        }
    }

    /// The address of a piece of the stack that holds the words: how the
    /// runtime is given a value of several words. The call that reads them
    /// follows at once, so a function has one such piece for the first value
    /// of a call, one for the second and one for a value that is counted
    /// (`which`), each as large as the largest value that lay there: its
    /// frame does not grow with the number of comparisons in it.
    fn spill(&mut self, which: usize, w: &[ir::Value]) -> ir::Value {
        let size = 8 * w.len() as u32;
        let slot = match self.spills[which] {
            Some(slot) => {
                let data = &mut self.b.func.sized_stack_slots[slot];
                data.size = data.size.max(size);
                slot
            }
            None => {
                let slot = self.b.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    size,
                    3,
                ));
                self.spills[which] = Some(slot);
                slot
            }
        };
        for (i, v) in w.iter().enumerate() {
            self.b.ins().stack_store(I64, *v, slot, 8 * i as i32);
        }
        self.b.ins().stack_addr(I64, slot, 0)
    }

    /// Where each of some fields begins when they lie one after the other,
    /// in words, and how many words they are together.
    fn offsets(&mut self, fields: &[Ty]) -> (Vec<usize>, usize) {
        let mut at = 0;
        let offsets = fields
            .iter()
            .map(|t| {
                let offset = at;
                at += self.size(t);
                offset
            })
            .collect();
        (offsets, at)
    }

    /// The words of a local.
    fn local(&mut self, id: LocalId) -> Words {
        let vars = self.vars[id.0 as usize].clone();
        vars.iter().map(|var| self.b.use_var(*var)).collect()
    }

    /// The flat list of a function's parameter words, parameter by
    /// parameter.
    fn parameters(&mut self, words: &[ir::Value]) -> Vec<Words> {
        let mut at = 0;
        let f = self.f;
        f.param_types
            .iter()
            .map(|t| {
                let ty = self.ty(t);
                let n = self.size(&ty);
                at += n;
                words[at - n..at].to_vec()
            })
            .collect()
    }

    /// The address of element `i` of a list whose elements are `n` words.
    fn element(&mut self, list: ir::Value, i: ir::Value, n: usize) -> ir::Value {
        let buffer = self.load(list, LIST_ITEMS);
        let offset = match n {
            1 => self.b.ins().ishl_imm_s(i, 3),
            2 => self.b.ins().ishl_imm_s(i, 4),
            4 => self.b.ins().ishl_imm_s(i, 5),
            _ => self.b.ins().imul_imm_s(i, 8 * n as i64),
        };
        self.b.ins().iadd(buffer, offset)
    }

    // ---- Reading without a reference ----
    //
    // A value read out of an object is held by that object. Taking a
    // reference of one's own guards against the object letting go of it;
    // where it provably cannot before the value has been used, the two
    // count operations are left out. `quiet.rs` says what "cannot" means.

    /// Stops the program if `i` is not an index of the list or string.
    fn check_index(&mut self, object: ir::Value, i: ir::Value, is_str: bool, span: Span) {
        let len = self.load(object, LIST_LEN);
        debug_assert_eq!(LIST_LEN, STR_LEN);
        let outside = self.b.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, i, len);
        self.fail_if(outside, "tarn_err_index", |cx| {
            let what = cx.iconst(i64::from(is_str));
            vec![cx.pos(span), i, len, what]
        });
    }

    /// True if evaluating `e` makes no object let go of a reference and
    /// gives no local a new value: what may be evaluated between reading
    /// a value out of an object and using it.
    fn quiet(&self, e: &Expr) -> bool {
        // Comparing and printing a map runs code of the library; if that
        // were not quiet, no function is marked as quiet and nothing is.
        if !self.g.quiet.iter().any(|q| *q) {
            return false;
        }
        match &e.kind {
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Str(_)
            | ExprKind::Unit
            | ExprKind::Local(_)
            | ExprKind::FnRef { .. }
            | ExprKind::Lambda { .. } => true,
            ExprKind::Call { func, args, .. } => {
                self.g.quiet[func.0 as usize] && args.iter().all(|a| self.quiet(a))
            }
            ExprKind::Tuple(items) | ExprKind::List(items) | ExprKind::Concat(items) => {
                items.iter().all(|a| self.quiet(a))
            }
            ExprKind::Variant { args, .. } => args.iter().all(|a| self.quiet(a)),
            ExprKind::Struct { fields, .. } => fields.iter().all(|(_, a)| self.quiet(a)),
            ExprKind::TupleField(a, _) | ExprKind::Field(a, _) | ExprKind::Unary(_, a) => {
                self.quiet(a)
            }
            ExprKind::Index(a, b) | ExprKind::Binary(_, a, b) => self.quiet(a) && self.quiet(b),
            // Anything with statements, loops or ways out is not looked
            // into.
            _ => false,
        }
    }

    /// True if `e` reads a value where it lies, starting from a local:
    /// `p`, `p.name`, `xs[i]`, `self.items[i].1`, with indexes that are
    /// quiet. Such a value can be had without counting anything.
    fn peekable(&mut self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Local(_) => true,
            ExprKind::TupleField(base, index) | ExprKind::Field(base, index) => {
                let base_ty = self.ty(&base.ty);
                (*index as usize) < self.g.struct_fields(&base_ty).len() && self.peekable(base)
            }
            ExprKind::Index(base, index) => {
                matches!(self.ty(&base.ty), Ty::List(_))
                    && self.ty(&index.ty) == Ty::Int
                    && self.quiet(index)
                    && self.peekable(base)
            }
            _ => false,
        }
    }

    /// The value of `e` for a use that is over before anything can make
    /// an object let go of it: borrowed where `e` reads it where it lies,
    /// as `expr` gives it otherwise.
    fn peek(&mut self, e: &'p Expr) -> Val {
        if !self.quiet(e) || !self.peekable(e) {
            return self.expr(e);
        }
        Val {
            w: self.peeked(e),
            owned: false,
        }
    }

    /// The words of a `peekable` expression, with no reference taken.
    fn peeked(&mut self, e: &'p Expr) -> Words {
        match &e.kind {
            ExprKind::TupleField(base, index) | ExprKind::Field(base, index) => {
                let base_ty = self.ty(&base.ty);
                let ty = self.ty(&e.ty);
                let fields = self.g.struct_fields(&base_ty);
                let (offsets, _) = self.offsets(&fields);
                let n = self.size(&ty);
                let object = self.peeked(base);
                let at = offsets[*index as usize];
                if self.flat(&base_ty) {
                    object[at..at + n].to_vec()
                } else {
                    self.load_words(object[0], FIELDS + 8 * at as i32, n)
                }
            }
            ExprKind::Index(base, index) => {
                let ty = self.ty(&e.ty);
                let object = self.peeked(base)[0];
                let i = self.expr(index).v();
                self.check_index(object, i, false, e.span);
                let n = self.size(&ty);
                let at = self.element(object, i, n);
                self.load_words(at, 0, n)
            }
            ExprKind::Local(id) => self.local(*id),
            _ => self.expr(e).w,
        }
    }

    /// The local a `peekable` expression starts from.
    fn root(e: &Expr) -> Option<LocalId> {
        match &e.kind {
            ExprKind::Local(id) => Some(*id),
            ExprKind::TupleField(base, _) | ExprKind::Field(base, _) | ExprKind::Index(base, _) => {
                Self::root(base)
            }
            _ => None,
        }
    }

    /// Whether the field or element that is assigned to holds a counted
    /// reference in this instance of the function.
    fn place_counted(&mut self, place: &Place) -> bool {
        match place {
            Place::Local(_) => false,
            Place::Field(object, index) => {
                let object_ty = self.ty(&object.ty);
                match self.g.struct_fields(&object_ty).get(*index as usize) {
                    Some(field) => self.refs(field),
                    None => true,
                }
            }
            Place::Index(list, _) => match self.ty(&list.ty) {
                Ty::List(item) => self.refs(&item),
                _ => true,
            },
        }
    }

    /// Finds the locals that can hold their value without a reference:
    /// `let a = xs[i]`, never given another value, read from where it lies
    /// starting at a local that is never given another value either, in a
    /// block whose remaining statements are quiet. Then the list holds the
    /// element for as long as `a` can be used, and so on up to the local,
    /// which holds the list.
    fn find_borrows(&mut self, e: &'p Expr) {
        if let ExprKind::Block(stmts, tail) = &e.kind {
            for (i, s) in stmts.iter().enumerate() {
                let Stmt::Let {
                    pat: Pat::Bind(local),
                    value,
                    else_: None,
                } = s
                else {
                    continue;
                };
                if !self.may_borrow(*local, value) {
                    continue;
                }
                let quiet = self.g.quiet.clone();
                let mut holds = |place: &Place| self.place_counted(place);
                let disturbed = stmts[i + 1..]
                    .iter()
                    .any(|s| super::quiet::stmt_disturbs(s, &quiet, &mut holds))
                    || tail
                        .as_ref()
                        .is_some_and(|t| super::quiet::disturbs(t, &quiet, &mut holds));
                if !disturbed {
                    self.borrows[local.0 as usize] = true;
                }
            }
        }
        e.each_child(&mut |c| self.find_borrows(c));
    }

    fn may_borrow(&mut self, local: LocalId, value: &Expr) -> bool {
        let f = self.f;
        let ty = self.local_tys[local.0 as usize].clone();
        let stays = |l: LocalId| !f.locals[l.0 as usize].mutable;
        !matches!(value.kind, ExprKind::Local(_))
            && stays(local)
            && self.refs(&ty)
            && self.ty(&value.ty) == ty
            && self.quiet(value)
            && self.peekable(value)
            && Self::root(value).is_some_and(|root| root != local && stays(root))
    }

    // ---- Reference counting ----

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

    /// Adds or removes one reference to a value: to each of its parts that
    /// is counted. `loose`: the value may be a local that was never bound,
    /// whose words are all 0.
    fn count_val(&mut self, w: &[ir::Value], ty: &Ty, up: bool, loose: bool) {
        let layout = self.g.layout(ty);
        if !layout.refs {
            return;
        }
        match &layout.shape {
            Shape::One => {
                let small = loose || self.g.small(ty);
                self.count(w[0], small, up);
            }
            Shape::Tuple(fields) => {
                let mut at = 0;
                for field in fields {
                    let n = self.size(field);
                    self.count_val(&w[at..at + n], field, up, loose);
                    at += n;
                }
            }
            Shape::Enum(variants) => {
                // Where every variant has a reference or nothing in a
                // word, the word says by itself whether it is counted: a
                // word that is not used is 0.
                if !layout.classes.contains(&Class::Mixed) {
                    for (i, class) in layout.classes.iter().enumerate() {
                        if *class == Class::Pointer {
                            self.count(w[i], true, up);
                        }
                    }
                    return;
                }
                // Where each variant by itself has a reference or a number
                // in a word, the index says which: one test for each word
                // that is a reference in some variants and a number in
                // others, whatever the number of variants.
                let per: Vec<Vec<Class>> = variants
                    .iter()
                    .map(|fields| {
                        let mut classes = Vec::new();
                        for field in fields {
                            classes.extend(self.g.layout(field).classes.iter().copied());
                        }
                        classes
                    })
                    .collect();
                if variants.len() <= 64 && per.iter().all(|c| !c.contains(&Class::Mixed)) {
                    for i in 0..layout.words - 1 {
                        let mut pointers: u64 = 0;
                        for (index, classes) in per.iter().enumerate() {
                            if classes.get(i) == Some(&Class::Pointer) {
                                pointers |= 1 << index;
                            }
                        }
                        if pointers == 0 {
                            continue;
                        }
                        if !per.iter().any(|c| c.get(i) == Some(&Class::Plain)) {
                            self.count(w[1 + i], true, up);
                            continue;
                        }
                        let (this, next) = (self.b.create_block(), self.b.create_block());
                        let set = self.iconst(pointers as i64);
                        let bit = self.b.ins().ushr(set, w[0]);
                        let is = self.b.ins().band_imm_s(bit, 1);
                        self.branch(is, this, next);
                        self.b.switch_to_block(this);
                        self.count(w[1 + i], true, up);
                        self.jump(next, &[]);
                        self.b.switch_to_block(next);
                    }
                    return;
                }
                // What is left: more variants than a word has bits, or a
                // variant with a flat enum inside whose words depend on
                // its own index. A test of the index for each variant is
                // fine for a few; for many, every copy of a value would be
                // that much code, so the runtime does it from the type's
                // description.
                if self.count_sites(ty) > INLINE_COUNTS {
                    let desc = self.desc(ty);
                    let at = self.spill(2, w);
                    self.rt(
                        if up {
                            "tarn_incref_at"
                        } else {
                            "tarn_decref_at"
                        },
                        &[desc, at],
                    );
                    return;
                }
                let done = self.b.create_block();
                for (index, fields) in variants.iter().enumerate() {
                    if !fields.iter().any(|t| self.refs(t)) {
                        continue;
                    }
                    let (this, next) = (self.b.create_block(), self.b.create_block());
                    let is = self.b.ins().icmp_imm_s(IntCC::Equal, w[0], index as i64);
                    self.branch(is, this, next);
                    self.b.switch_to_block(this);
                    let mut at = 1;
                    for field in fields {
                        let n = self.size(field);
                        self.count_val(&w[at..at + n], field, up, loose);
                        at += n;
                    }
                    self.jump(done, &[]);
                    self.b.switch_to_block(next);
                }
                self.jump(done, &[]);
                self.b.switch_to_block(done);
            }
        }
    }

    /// How many tests and count operations `count_val` writes for a value
    /// of this type when it does everything in line.
    fn count_sites(&mut self, ty: &Ty) -> usize {
        let layout = self.g.layout(ty);
        if !layout.refs {
            return 0;
        }
        match &layout.shape {
            Shape::One => 1,
            Shape::Tuple(fields) => fields.iter().map(|t| self.count_sites(t)).sum(),
            Shape::Enum(variants) => {
                let pointers = |c: &&Class| **c != Class::Plain;
                let simple = variants.len() <= 64
                    && variants
                        .iter()
                        .flatten()
                        .all(|t| !self.g.layout(t).classes.contains(&Class::Mixed));
                if simple || !layout.classes.contains(&Class::Mixed) {
                    return layout.classes.iter().filter(pointers).count();
                }
                variants
                    .iter()
                    .map(|fields| {
                        let inside: usize = fields.iter().map(|t| self.count_sites(t)).sum();
                        if inside == 0 { 0 } else { 1 + inside }
                    })
                    .sum()
            }
        }
    }

    fn incref(&mut self, w: &[ir::Value], ty: &Ty) {
        self.count_val(w, ty, true, false);
    }

    fn decref(&mut self, w: &[ir::Value], ty: &Ty) {
        self.count_val(w, ty, false, false);
    }

    /// A reference of the caller's own.
    fn own(&mut self, val: Val, ty: &Ty) -> Words {
        if !val.owned {
            self.incref(&val.w, ty);
        }
        val.w
    }

    /// Releases a value nobody wants.
    fn discard(&mut self, val: &Val, ty: &Ty) {
        if val.owned {
            self.decref(&val.w, ty);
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
            let (w, ty) = self.temps[i].clone();
            self.decref(&w, &ty);
        }
    }

    fn hold(&mut self, w: &[ir::Value], ty: &Ty) {
        if self.refs(ty) {
            self.temps.push((w.to_vec(), ty.clone()));
        }
    }

    /// Evaluates expressions from left to right. Every value stays valid
    /// until `release` of the mark taken before: the owned ones wait as
    /// temporaries, and a borrowed one becomes owned if a later expression
    /// may change the local it was read from.
    ///
    /// `brief`: what uses the values does so at once and is quiet (an
    /// operator, a quiet function). Then a value that an object holds needs
    /// no reference, if the expressions after it are quiet too (`peek`).
    fn operands(&mut self, exprs: &[&'p Expr], brief: bool) -> Vec<Words> {
        self.operand_vals(exprs, brief)
            .into_iter()
            .map(|val| val.w)
            .collect()
    }

    /// As `operands`; `owned` says that the value waits as a temporary.
    fn operand_vals(&mut self, exprs: &[&'p Expr], brief: bool) -> Vec<Val> {
        // What each expression needs to know about the ones after it is
        // found in one pass from the right: a string of thousands of
        // pieces is not millions of questions.
        let n = exprs.len();
        // `brief`, and every later expression is quiet.
        let mut at_once = vec![false; n];
        if brief {
            let mut quiet = true;
            for i in (0..n).rev() {
                at_once[i] = quiet;
                quiet = quiet && self.quiet(exprs[i]);
            }
        }
        // The expression is a local that holds references, and a later
        // expression may give that local a new value.
        let mut bound_later = vec![false; n];
        let mut counted = Vec::with_capacity(n);
        for e in exprs {
            let ty = self.ty(&e.ty);
            counted.push(matches!(e.kind, ExprKind::Local(_)) && self.refs(&ty));
        }
        if let Some(first) = counted.iter().position(|c| *c) {
            let mut bound: HashSet<LocalId> = HashSet::new();
            for i in (first..n).rev() {
                if let (true, ExprKind::Local(id)) = (counted[i], &exprs[i].kind) {
                    bound_later[i] = bound.contains(id);
                }
                each_write(exprs[i], &mut |id| {
                    bound.insert(id);
                });
            }
        }
        let mut values = Vec::with_capacity(n);
        for (i, e) in exprs.iter().enumerate() {
            let mut val = if at_once[i] {
                self.peek(e)
            } else {
                self.expr(e)
            };
            let ty = self.ty(&e.ty);
            let kept = self.refs(&ty);
            if !val.owned && kept && bound_later[i] {
                self.incref(&val.w, &ty);
                val.owned = true;
            }
            val.owned &= kept;
            if val.owned {
                self.hold(&val.w, &ty);
            }
            values.push(val);
        }
        values
    }

    /// As `operands`, for values that are wanted as values of the given
    /// types: the arguments of a call.
    fn operands_as(&mut self, exprs: &[&'p Expr], types: &[Ty], brief: bool) -> Vec<Words> {
        let values = self.operands(exprs, brief);
        values
            .into_iter()
            .zip(types)
            .map(|(w, ty)| {
                let n = self.size(ty);
                self.fit(w, n)
            })
            .collect()
    }

    /// Evaluates expressions from left to right as values of the given
    /// types, every one owned: for values that will be stored. Storing
    /// them is `forget`ting the temporaries.
    fn owned_operands(&mut self, exprs: &[&'p Expr], types: &[Ty]) -> Vec<Words> {
        let mut values = Vec::with_capacity(exprs.len());
        for (e, want) in exprs.iter().zip(types) {
            let w = self.value_as(e, want);
            self.hold(&w, want);
            values.push(w);
        }
        values
    }

    /// The value of `e` as a value of type `want`, owned. The types differ
    /// when a branch never finishes, or when its value is not used.
    fn value_as(&mut self, e: &'p Expr, want: &Ty) -> Words {
        let val = self.expr(e);
        let have = self.ty(&e.ty);
        let n = self.size(want);
        if val.w.len() != n {
            self.discard(&val, &have);
            return self.zeros(n);
        }
        if self.refs(want) {
            if self.refs(&have) {
                self.own(val, &have)
            } else {
                val.w
            }
        } else if self.refs(&have) {
            self.discard(&val, &have);
            self.zeros(n)
        } else {
            val.w
        }
    }

    // ---- The function ----

    fn function(&mut self, is_lambda: bool) {
        let f = self.f;
        let entry = self.b.create_block();
        self.b.append_block_params_for_function_params(entry);
        self.b.switch_to_block(entry);
        let params: Words = self.b.block_params(entry).to_vec();
        let zero = self.iconst(0);
        for i in 0..f.locals.len() {
            let ty = self.local_tys[i].clone();
            let vars: Vec<Variable> = (0..self.size(&ty))
                .map(|_| {
                    let var = self.b.declare_var(I64);
                    self.b.def_var(var, zero);
                    var
                })
                .collect();
            self.vars.push(vars);
        }
        let skip = usize::from(is_lambda);
        let args = self.parameters(&params[skip..]);
        // A function without a body has no locals for its parameters.
        for (i, words) in args.iter().enumerate().take(f.locals.len()) {
            for (var, v) in self.vars[i].clone().iter().zip(words) {
                self.b.def_var(*var, *v);
            }
        }
        if is_lambda {
            let captured: Vec<Ty> = f
                .captures
                .iter()
                .map(|c| self.local_tys[c.0 as usize].clone())
                .collect();
            let (offsets, _) = self.offsets(&captured);
            for (i, local) in f.captures.iter().enumerate() {
                let vars = self.vars[local.0 as usize].clone();
                let w = self.load_words(
                    params[0],
                    CLOSURE_FIELDS + 8 * offsets[i] as i32,
                    vars.len(),
                );
                for (var, v) in vars.iter().zip(w) {
                    self.b.def_var(*var, v);
                }
            }
        }
        // A lambda of the library may be called by the program.
        let saved = if is_lambda && f.is_std {
            Some(self.enter_from_value())
        } else {
            None
        };

        let ret = self.ty(&f.ret);
        let results = self.size(&ret);
        self.exit = self.b.create_block();
        for _ in 0..results {
            self.b.append_block_param(self.exit, I64);
        }
        if let Some(body) = &f.body {
            self.find_borrows(body);
        }
        let result = match (&f.body, f.intrinsic) {
            (_, Some(which)) => {
                let targs = self.targs;
                self.intrinsic(which, targs, &args, None)
            }
            (Some(body), None) => self.value_as(body, &ret),
            (None, None) => {
                self.g.error(format!("`{}` has no code", f.name));
                self.zeros(results)
            }
        };
        self.jump(self.exit, &result);

        self.b.switch_to_block(self.exit);
        let result = self.b.block_params(self.exit).to_vec();
        for i in f.params as usize..f.locals.len() {
            if f.captures.contains(&LocalId(i as u32)) || self.borrows[i] {
                continue;
            }
            let ty = self.local_tys[i].clone();
            if self.refs(&ty) {
                // A local that was never bound holds 0.
                let w = self.local(LocalId(i as u32));
                self.count_val(&w, &ty, false, true);
            }
        }
        if let Some(saved) = saved {
            self.set_global("tarn_entry", saved);
        }
        self.b.ins().return_(&result);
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

    /// Stops the program if the stack is used up: before a call, the stack
    /// pointer may not be below the limit. What the function that is
    /// called needs lies below the limit, where the runtime keeps room
    /// free; a function that needs more than that checks where it is
    /// entered (`LARGEST_FRAME`).
    fn check_stack(&mut self, span: Span) {
        let limit = self.get_global("tarn_stack_limit");
        let sp = self.b.ins().get_stack_pointer(I64);
        let over = self.b.ins().icmp(IntCC::UnsignedLessThan, sp, limit);
        self.fail_if(over, "tarn_err_stack", |cx| vec![cx.pos(span)]);
    }

    // ---- Expressions ----

    /// The value of an expression: as many words as its type says.
    fn expr(&mut self, e: &'p Expr) -> Val {
        let val = self.expr_of_kind(e);
        // A call that never returns, a `return`, a `break`: one word, of
        // which nothing is used. Where a type is written (`let x: Str? =
        // todo()`), the checker gives such an expression that type, and
        // what is compiled after it expects its words.
        if val.w.len() == 1 && matches!(e.ty, Ty::Tuple(_) | Ty::Adt(..) | Ty::Param(..)) {
            let ty = self.ty(&e.ty);
            let n = self.size(&ty);
            if n != 1 {
                return Val {
                    w: self.zeros(n),
                    owned: false,
                };
            }
        }
        val
    }

    fn expr_of_kind(&mut self, e: &'p Expr) -> Val {
        match &e.kind {
            ExprKind::Int(n) => self.plain(*n),
            ExprKind::Float(x) => self.plain(x.to_bits() as i64),
            ExprKind::Bool(x) => self.plain(i64::from(*x)),
            ExprKind::Unit => self.plain(0),
            ExprKind::Str(s) => {
                let id = self.g.string(s);
                let v = self.data(id);
                self.one(v, false)
            }
            ExprKind::Local(id) => Val {
                w: self.local(*id),
                owned: false,
            },
            ExprKind::FnRef { func, targs } => {
                let targs = targs.iter().map(|t| self.ty(t)).collect();
                let id = self.g.fn_value(*func, targs);
                let v = self.data(id);
                self.one(v, false)
            }
            ExprKind::Call { func, targs, args } => {
                let program = self.g.program;
                let callee = &program.fns[func.0 as usize];
                let targs: Vec<Ty> = targs.iter().map(|t| self.ty(t)).collect();
                let params: Vec<Ty> = callee.param_types.iter().map(|t| t.subst(&targs)).collect();
                let mark = self.temps.len();
                let args: Vec<&Expr> = args.iter().collect();
                // A quiet callee makes no object let go of an argument.
                let brief = self.g.quiet[func.0 as usize];
                let values = self.operands_as(&args, &params, brief);
                let result = match callee.intrinsic {
                    Some(which) => self.intrinsic(which, &targs, &values, Some(e.span)),
                    None => {
                        self.check_stack(e.span);
                        let id = self.g.instance(*func, targs);
                        // A function whose frame is too large for the
                        // check above checks where it is entered, and
                        // reports at the call it finds noted.
                        if self.g.deep.contains(&id) {
                            let here = self.pos(e.span);
                            self.set_global("tarn_call_pos", here);
                        } else {
                            self.unnoted.push(id);
                        }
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
                        let call = self.b.ins().call(target, &values.concat());
                        let result = self.b.inst_results(call).to_vec();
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
                let ty = self.ty(&e.ty);
                Val {
                    w: result,
                    owned: self.refs(&ty),
                }
            }
            ExprKind::CallValue { callee, args } => {
                let callee_ty = self.ty(&callee.ty);
                let (params, ret) = match &callee_ty {
                    Ty::Fn(params, ret) => (params.clone(), (**ret).clone()),
                    _ => (
                        args.iter().map(|a| self.ty(&a.ty)).collect(),
                        self.ty(&e.ty),
                    ),
                };
                let mark = self.temps.len();
                let mut all: Vec<&Expr> = vec![callee];
                all.extend(args.iter());
                let mut types = vec![callee_ty];
                types.extend(params.iter().cloned());
                let values = self.operands_as(&all, &types, false);
                self.check_stack(e.span);
                let here = self.pos(e.span);
                self.set_global("tarn_call_pos", here);
                let code = self.load(values[0][0], CLOSURE_CODE);
                let sig = self.g.signature_for(&params, &ret, true);
                let sig = self.b.import_signature(sig);
                let call = self.b.ins().call_indirect(sig, code, &values.concat());
                let result = self.b.inst_results(call).to_vec();
                self.release(mark);
                let ty = self.ty(&e.ty);
                Val {
                    w: result,
                    owned: self.refs(&ty),
                }
            }
            ExprKind::Tuple(items) => {
                let ty = self.ty(&e.ty);
                let items: Vec<&Expr> = items.iter().collect();
                if self.flat(&ty) {
                    let types = self.g.struct_fields(&ty);
                    let mark = self.temps.len();
                    let values = self.owned_operands(&items, &types);
                    // The tuple has the references now.
                    self.temps.truncate(mark);
                    return Val {
                        w: values.concat(),
                        owned: self.refs(&ty),
                    };
                }
                self.object(&ty, None, &items, None)
            }
            ExprKind::Struct { fields, .. } => {
                let ty = self.ty(&e.ty);
                let exprs: Vec<&Expr> = fields.iter().map(|(_, e)| e).collect();
                let order: Vec<usize> = fields.iter().map(|(i, _)| *i as usize).collect();
                self.object(&ty, None, &exprs, Some(&order))
            }
            ExprKind::Variant { variant, args, .. } => {
                let ty = self.ty(&e.ty);
                let args: Vec<&Expr> = args.iter().collect();
                let words = self.size(&ty);
                if words > 1 {
                    let types = self.g.variant_fields(&ty, *variant);
                    let mark = self.temps.len();
                    let values = self.owned_operands(&args, &types);
                    self.temps.truncate(mark);
                    let mut w = vec![self.iconst(i64::from(*variant))];
                    w.extend(values.concat());
                    // The words this variant does not use.
                    let unused = self.zeros(words.saturating_sub(w.len()));
                    w.extend(unused);
                    w.truncate(words);
                    return Val {
                        w,
                        owned: self.refs(&ty),
                    };
                }
                if args.is_empty() {
                    return self.plain(i64::from(*variant));
                }
                self.object(&ty, Some(*variant), &args, None)
            }
            ExprKind::List(items) => {
                let ty = self.ty(&e.ty);
                let item_ty = match &ty {
                    Ty::List(item) => (**item).clone(),
                    _ => Ty::Error,
                };
                let words = self.size(&item_ty);
                let mark = self.temps.len();
                let exprs: Vec<&Expr> = items.iter().collect();
                let types = vec![item_ty; exprs.len()];
                let values = self.owned_operands(&exprs, &types);
                let desc = self.desc(&ty);
                let n = self.iconst(values.len() as i64);
                let list = self.rt("tarn_list_new", &[desc, n]);
                if !values.is_empty() {
                    let buffer = self.load(list, LIST_ITEMS);
                    for (i, w) in values.iter().enumerate() {
                        self.store_words(w, buffer, 8 * (i * words) as i32);
                    }
                    self.store(n, list, LIST_LEN);
                }
                self.temps.truncate(mark);
                self.one(list, true)
            }
            ExprKind::TupleField(base, index) | ExprKind::Field(base, index) => {
                let base_ty = self.ty(&base.ty);
                let ty = self.ty(&e.ty);
                let index = *index as usize;
                let fields = self.g.struct_fields(&base_ty);
                let (offsets, _) = self.offsets(&fields);
                let n = self.size(&ty);
                let object = self.peek(base);
                if index >= fields.len() {
                    // The base never finishes.
                    self.discard(&object, &base_ty);
                    let w = self.zeros(n);
                    return Val { w, owned: false };
                }
                let at = offsets[index];
                if self.flat(&base_ty) {
                    let part = object.w[at..at + n].to_vec();
                    if object.owned {
                        // The other parts are let go; this one is kept.
                        for (i, field) in fields.iter().enumerate() {
                            if i != index {
                                let m = self.size(field);
                                self.decref(&object.w[offsets[i]..offsets[i] + m], field);
                            }
                        }
                    } else {
                        self.incref(&part, &ty);
                    }
                    return Val {
                        w: part,
                        owned: self.refs(&ty),
                    };
                }
                let w = self.load_words(object.v(), FIELDS + 8 * at as i32, n);
                // The object may let go of the value at any time.
                self.incref(&w, &ty);
                self.discard(&object, &base_ty);
                Val {
                    w,
                    owned: self.refs(&ty),
                }
            }
            ExprKind::Index(base, index) => {
                let base_ty = self.ty(&base.ty);
                let ty = self.ty(&e.ty);
                let mark = self.temps.len();
                let values = self.operands(&[base, index], true);
                let (object, i) = (values[0][0], values[1][0]);
                let is_str = base_ty == Ty::Str;
                self.check_index(object, i, is_str, e.span);
                let w = if is_str {
                    let at = self.b.ins().iadd(object, i);
                    vec![
                        self.b
                            .ins()
                            .uload8(I64, MemFlagsData::trusted(), at, STR_BYTES as i32),
                    ]
                } else {
                    let n = self.size(&ty);
                    let at = self.element(object, i, n);
                    let w = self.load_words(at, 0, n);
                    self.incref(&w, &ty);
                    w
                };
                self.release(mark);
                Val {
                    w,
                    owned: self.refs(&ty),
                }
            }
            ExprKind::Unary(op, operand) => {
                let x = self.expr(operand).v();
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
                self.one(v, false)
            }
            ExprKind::Binary(op @ (BinOp::And | BinOp::Or), l, r) => {
                let more = self.b.create_block();
                let done = self.b.create_block();
                self.b.append_block_param(done, I64);
                let left = self.expr(l).v();
                let short = BlockArg::Value(left);
                if *op == BinOp::And {
                    self.b.ins().brif(left, more, &[], done, &[short]);
                } else {
                    self.b.ins().brif(left, done, &[short], more, &[]);
                }
                self.b.switch_to_block(more);
                let right = self.expr(r).v();
                self.jump(done, &[right]);
                self.b.switch_to_block(done);
                let v = self.b.block_params(done)[0];
                self.one(v, false)
            }
            ExprKind::Binary(op, l, r) => {
                // One side may be an expression that never finishes.
                let operand_ty = match self.ty(&l.ty) {
                    Ty::Never => self.ty(&r.ty),
                    ty => ty,
                };
                let mark = self.temps.len();
                let types = [operand_ty.clone(), operand_ty.clone()];
                let values = self.operands_as(&[l, r], &types, true);
                let v = self.binary(*op, &operand_ty, &values[0], &values[1], e.span);
                self.release(mark);
                let ty = self.ty(&e.ty);
                Val {
                    w: vec![v],
                    owned: self.refs(&ty),
                }
            }
            ExprKind::Concat(parts) => {
                let mark = self.temps.len();
                let exprs: Vec<&Expr> = parts.iter().collect();
                let values: Words = self.operands(&exprs, true).iter().map(|w| w[0]).collect();
                let v = match values.as_slice() {
                    [] => {
                        let id = self.g.string(b"");
                        self.data(id)
                    }
                    [a, b] => self.rt("tarn_str_concat", &[*a, *b]),
                    _ => {
                        let parts = self.spill(0, &values);
                        let n = self.iconst(values.len() as i64);
                        self.rt("tarn_str_concat_n", &[parts, n])
                    }
                };
                self.release(mark);
                // The text of no pieces is a constant, not a new string.
                self.one(v, !values.is_empty())
            }
            ExprKind::If(cond, then, otherwise) => {
                let ty = self.ty(&e.ty);
                let (yes, no, done) = (
                    self.b.create_block(),
                    self.b.create_block(),
                    self.b.create_block(),
                );
                for _ in 0..self.size(&ty) {
                    self.b.append_block_param(done, I64);
                }
                let c = self.expr(cond).v();
                self.branch(c, yes, no);
                for (block, branch) in [(yes, then), (no, otherwise)] {
                    self.b.switch_to_block(block);
                    let w = self.value_as(branch, &ty);
                    self.jump(done, &w);
                }
                self.b.switch_to_block(done);
                Val {
                    w: self.b.block_params(done).to_vec(),
                    owned: self.refs(&ty),
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                let ty = self.ty(&e.ty);
                let subject_ty = self.ty(&scrutinee.ty);
                let mark = self.temps.len();
                // The patterns look at the value at once and take
                // references to what they bind. Binding a local lets go
                // of what it held the last time round a loop. That takes
                // nothing from this value: the locals of a pattern are
                // its own, so none is the local the read starts from, and
                // every object on the way from that local to the value is
                // held by the one before it.
                let mut subject = self.peek(scrutinee);
                // A guard may change the local the value was read from.
                if !subject.owned && arms.iter().any(|a| a.guard.is_some()) {
                    self.incref(&subject.w, &subject_ty);
                    subject.owned = true;
                }
                let done = self.b.create_block();
                for _ in 0..self.size(&ty) {
                    self.b.append_block_param(done, I64);
                }
                for arm in arms {
                    if subject.owned {
                        self.hold(&subject.w, &subject_ty);
                    }
                    let next = self.b.create_block();
                    self.pattern(&arm.pat, &subject.w, &subject_ty, next);
                    if let Some(guard) = &arm.guard {
                        let holds = self.expr(guard).v();
                        let body = self.b.create_block();
                        self.branch(holds, body, next);
                        self.b.switch_to_block(body);
                    }
                    // What the arm uses of the value, it has bound.
                    self.release(mark);
                    let w = self.value_as(&arm.body, &ty);
                    self.jump(done, &w);
                    self.b.switch_to_block(next);
                }
                let here = self.pos(e.span);
                self.rt("tarn_err_match", &[here]);
                self.b.ins().trap(TrapCode::unwrap_user(1));
                self.b.switch_to_block(done);
                Val {
                    w: self.b.block_params(done).to_vec(),
                    owned: self.refs(&ty),
                }
            }
            ExprKind::Block(stmts, tail) => {
                for s in stmts {
                    self.stmt(s);
                }
                match tail {
                    Some(tail) => {
                        let ty = self.ty(&e.ty);
                        let w = self.value_as(tail, &ty);
                        Val {
                            w,
                            owned: self.refs(&ty),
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
                let c = self.expr(cond).v();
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
                let first = self.expr(start).v();
                let end = self.expr(end).v();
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
                self.b.def_var(self.vars[local.0 as usize][0], i);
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
                let words = self.size(&item_ty);
                // The loop keeps the list it began with, whatever happens
                // to the variable it was read from.
                let mark = self.temps.len();
                let val = self.expr(list);
                let object = self.own(val, &list_ty)[0];
                self.hold(&[object], &list_ty);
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
                let at = self.element(object, i, words);
                let item = self.load_words(at, 0, words);
                let never = self.b.create_block();
                self.pattern(pat, &item, &item_ty, never);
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
                let w = match value {
                    Some(value) => self.value_as(value, &ret),
                    None => {
                        let n = self.size(&ret);
                        self.zeros(n)
                    }
                };
                self.unwind(0);
                self.jump(self.exit, &w);
                self.dead();
                self.plain(0)
            }
            ExprKind::Lambda { func, captures } => {
                let captured: Vec<Ty> = captures
                    .iter()
                    .map(|c| self.local_tys[c.0 as usize].clone())
                    .collect();
                let (offsets, words) = self.offsets(&captured);
                let layout = self.g.closure_layout(&captured);
                let layout = self.data(layout);
                let size = self.iconst(i64::from(CLOSURE_FIELDS) + 8 * words as i64);
                let object = self.rt("tarn_alloc", &[layout, size]);
                let code = self.g.instance(*func, self.targs.to_vec());
                let code = self.g.module.declare_func_in_func(code, self.b.func);
                let code = self.b.ins().func_addr(I64, code);
                self.store(code, object, CLOSURE_CODE);
                for (i, (local, ty)) in captures.iter().zip(&captured).enumerate() {
                    let w = self.local(*local);
                    self.incref(&w, ty);
                    self.store_words(&w, object, CLOSURE_FIELDS + 8 * offsets[i] as i32);
                }
                self.one(object, true)
            }
        }
    }

    /// A new object: a tuple that is too large to lie flat, a struct, or a
    /// variant with fields of an enum that is not flat. `order`: where each
    /// value goes, if not in the order written.
    fn object(
        &mut self,
        ty: &Ty,
        variant: Option<u32>,
        fields: &[&'p Expr],
        order: Option<&[usize]>,
    ) -> Val {
        let types = match variant {
            Some(variant) => self.g.variant_fields(ty, variant),
            None => self.g.struct_fields(ty),
        };
        let (offsets, words) = self.offsets(&types);
        // The type of each value, in the order they are written.
        let written: Vec<Ty> = (0..fields.len())
            .map(|i| {
                let slot = order.map_or(i, |o| o[i]);
                types.get(slot).cloned().unwrap_or(Ty::Error)
            })
            .collect();
        let mark = self.temps.len();
        let values = self.owned_operands(fields, &written);
        let desc = self.desc(ty);
        let first = if variant.is_some() {
            ENUM_FIELDS
        } else {
            FIELDS
        };
        let size = self.iconst(i64::from(first) + 8 * words as i64);
        let object = self.rt("tarn_alloc", &[desc, size]);
        if let Some(variant) = variant {
            let tag = self.iconst(i64::from(variant));
            self.store(tag, object, ENUM_TAG);
        }
        for (i, w) in values.iter().enumerate() {
            let slot = order.map_or(i, |o| o[i]);
            if let Some(offset) = offsets.get(slot) {
                self.store_words(w, object, first + 8 * *offset as i32);
            }
        }
        // The object owns the values now.
        self.temps.truncate(mark);
        self.one(object, true)
    }

    fn loop_body(&mut self, body: &'p Expr, continue_to: Block, break_to: Block) {
        self.loops.push(Loop {
            continue_to,
            break_to,
            temps: self.temps.len(),
        });
        let val = self.expr(body);
        let ty = self.ty(&body.ty);
        self.discard(&val, &ty);
        self.loops.pop();
    }

    // ---- Statements ----

    /// Gives a local a new value, which must be owned.
    fn bind(&mut self, local: LocalId, w: &[ir::Value]) {
        let vars = self.vars[local.0 as usize].clone();
        let ty = self.local_tys[local.0 as usize].clone();
        let w = self.fit(w.to_vec(), vars.len());
        if self.refs(&ty) {
            let old = self.local(local);
            for (var, v) in vars.iter().zip(&w) {
                self.b.def_var(*var, *v);
            }
            self.count_val(&old, &ty, false, true);
        } else {
            for (var, v) in vars.iter().zip(&w) {
                self.b.def_var(*var, *v);
            }
        }
    }

    fn stmt(&mut self, s: &'p Stmt) {
        match s {
            Stmt::Expr(e) => {
                let val = self.expr(e);
                let ty = self.ty(&e.ty);
                self.discard(&val, &ty);
            }
            Stmt::Let {
                pat: Pat::Bind(local),
                value,
                ..
            } if self.borrows[local.0 as usize] => {
                let w = self.peeked(value);
                let vars = self.vars[local.0 as usize].clone();
                for (var, v) in vars.iter().zip(&w) {
                    self.b.def_var(*var, *v);
                }
            }
            Stmt::Let {
                pat: Pat::Bind(local),
                value,
                ..
            } => {
                let ty = self.local_tys[local.0 as usize].clone();
                let w = self.value_as(value, &ty);
                self.bind(*local, &w);
            }
            Stmt::Let { pat, value, else_ } => {
                let ty = self.ty(&value.ty);
                let mark = self.temps.len();
                let val = self.expr(value);
                if val.owned {
                    self.hold(&val.w, &ty);
                }
                let (differs, done) = (self.b.create_block(), self.b.create_block());
                self.pattern(pat, &val.w, &ty, differs);
                self.release(mark);
                self.jump(done, &[]);
                self.b.switch_to_block(differs);
                match else_ {
                    Some(otherwise) => {
                        self.discard(&val, &ty);
                        // The block cannot finish: it returns, breaks or
                        // stops the program.
                        let val = self.expr(otherwise);
                        let ty = self.ty(&otherwise.ty);
                        self.discard(&val, &ty);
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
                    let w = self.value_as(value, &ty);
                    self.bind(*local, &w);
                }
                Place::Field(object, index) => {
                    let object_ty = self.ty(&object.ty);
                    let fields = self.g.struct_fields(&object_ty);
                    let (offsets, _) = self.offsets(&fields);
                    let index = *index as usize;
                    let ty = match fields.get(index) {
                        Some(ty) => ty.clone(),
                        None => self.ty(&value.ty),
                    };
                    let n = self.size(&ty);
                    let mark = self.temps.len();
                    let values = self.operand_vals(&[object, value], true);
                    let target = values[0].v();
                    let new = self.stored_as(&values[1], &ty);
                    let offset = FIELDS + 8 * offsets.get(index).copied().unwrap_or(0) as i32;
                    let old = self.load_words(target, offset, n);
                    self.store_words(&new, target, offset);
                    self.decref(&old, &ty);
                    self.release(mark);
                }
                Place::Index(list, index) => {
                    let ty = match self.ty(&list.ty) {
                        Ty::List(item) => *item,
                        _ => self.ty(&value.ty),
                    };
                    let n = self.size(&ty);
                    let mark = self.temps.len();
                    let values = self.operand_vals(&[list, index, value], true);
                    let (target, i) = (values[0].v(), values[1].v());
                    self.check_index(target, i, false, list.span);
                    let new = self.stored_as(&values[2], &ty);
                    let at = self.element(target, i, n);
                    let old = self.load_words(at, 0, n);
                    self.store_words(&new, at, 0);
                    self.decref(&old, &ty);
                    self.release(mark);
                }
            },
        }
    }

    /// The last of some operands as a reference to store: taken from the
    /// temporaries if it waits there, a new reference if it is borrowed.
    fn stored(&mut self, val: &Val, ty: &Ty) -> Words {
        if val.owned {
            let top = self.temps.pop();
            debug_assert!(
                top.is_some_and(|(w, _)| w == val.w),
                "the value to store is not the last temporary"
            );
        } else {
            self.incref(&val.w, ty);
        }
        val.w.clone()
    }

    /// As `stored`, for a place of the given type. A value that never
    /// comes to be (`c.pair = panic("stop")`) has one word whatever the
    /// place holds; nothing of it is stored or counted.
    fn stored_as(&mut self, val: &Val, ty: &Ty) -> Words {
        let n = self.size(ty);
        if val.w.len() == n {
            self.stored(val, ty)
        } else {
            self.zeros(n)
        }
    }

    // ---- Patterns ----

    /// Goes on if the value fits the pattern, binding its names; jumps to
    /// `differs` otherwise. The value is only looked at: what is bound gets
    /// a reference of its own.
    fn pattern(&mut self, pat: &'p Pat, w: &[ir::Value], ty: &Ty, differs: Block) {
        let check = |cx: &mut Self, fits: ir::Value| {
            let next = cx.b.create_block();
            cx.branch(fits, next, differs);
            cx.b.switch_to_block(next);
        };
        let v = w[0];
        match pat {
            Pat::Wild => {}
            Pat::Bind(local) => {
                self.incref(w, ty);
                self.bind(*local, w);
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
                let (offsets, _) = self.offsets(&fields);
                let flat = self.flat(ty);
                if flat || fields.is_empty() {
                    let fits = self
                        .b
                        .ins()
                        .icmp_imm_s(IntCC::Equal, v, i64::from(*variant));
                    check(self, fits);
                    if !flat {
                        return;
                    }
                } else {
                    if self.g.small(ty) {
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
                }
                for (i, (arg, field)) in args.iter().zip(&fields).enumerate() {
                    if matches!(arg, Pat::Wild) {
                        continue;
                    }
                    let n = self.size(field);
                    let part = if flat {
                        w[1 + offsets[i]..1 + offsets[i] + n].to_vec()
                    } else {
                        self.load_words(v, ENUM_FIELDS + 8 * offsets[i] as i32, n)
                    };
                    self.pattern(arg, &part, field, differs);
                }
            }
            Pat::Tuple(items) => {
                let fields = self.g.struct_fields(ty);
                let (offsets, _) = self.offsets(&fields);
                let flat = self.flat(ty);
                for (i, (item, field)) in items.iter().zip(&fields).enumerate() {
                    if matches!(item, Pat::Wild) {
                        continue;
                    }
                    let n = self.size(field);
                    let part = if flat {
                        w[offsets[i]..offsets[i] + n].to_vec()
                    } else {
                        self.load_words(v, FIELDS + 8 * offsets[i] as i32, n)
                    };
                    self.pattern(item, &part, field, differs);
                }
            }
            Pat::Or(alternatives) => {
                let fits = self.b.create_block();
                for (i, alternative) in alternatives.iter().enumerate() {
                    if i + 1 == alternatives.len() {
                        self.pattern(alternative, w, ty, differs);
                        self.jump(fits, &[]);
                    } else {
                        let next = self.b.create_block();
                        self.pattern(alternative, w, ty, next);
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

    fn binary(
        &mut self,
        op: BinOp,
        ty: &Ty,
        x: &[ir::Value],
        y: &[ir::Value],
        span: Span,
    ) -> ir::Value {
        if matches!(
            op,
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
        ) {
            return self.compare(op, ty, x, y, span);
        }
        let (x, y) = (x[0], y[0]);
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

    /// True if two values of the type are equal exactly when their words
    /// are: no word is a float, which has two zeros and a NaN, or the
    /// address of something that is compared by what it holds.
    fn bitwise(&mut self, ty: &Ty) -> bool {
        let layout = self.g.layout(ty);
        match &layout.shape {
            Shape::One => matches!(ty, Ty::Int | Ty::Bool | Ty::Unit) || self.g.all_small(ty),
            Shape::Tuple(fields) => fields.iter().all(|t| self.bitwise(t)),
            Shape::Enum(variants) => variants.iter().flatten().all(|t| self.bitwise(t)),
        }
    }

    fn compare(
        &mut self,
        op: BinOp,
        ty: &Ty,
        x: &[ir::Value],
        y: &[ir::Value],
        span: Span,
    ) -> ir::Value {
        let cc = match op {
            BinOp::Eq => IntCC::Equal,
            BinOp::Ne => IntCC::NotEqual,
            BinOp::Lt => IntCC::SignedLessThan,
            BinOp::Le => IntCC::SignedLessThanOrEqual,
            BinOp::Gt => IntCC::SignedGreaterThan,
            _ => IntCC::SignedGreaterThanOrEqual,
        };
        let equality = matches!(op, BinOp::Eq | BinOp::Ne);
        if x.len() > 1 {
            // A flat value. The words a variant does not use are 0 in
            // both, so where words say everything they are compared here.
            if equality && self.bitwise(ty) {
                let mut same = self.b.ins().icmp(IntCC::Equal, x[0], y[0]);
                for (a, b) in x.iter().zip(y).skip(1) {
                    let part = self.b.ins().icmp(IntCC::Equal, *a, *b);
                    same = self.b.ins().band(same, part);
                }
                let same = self.bool(same);
                return if op == BinOp::Eq {
                    same
                } else {
                    self.b.ins().bxor_imm_s(same, 1)
                };
            }
            let desc = self.desc(ty);
            let here = self.pos(span);
            let (x, y) = (self.spill(0, x), self.spill(1, y));
            let flag = if equality {
                let same = self.rt("tarn_eq_at", &[desc, x, y, here]);
                let want = i64::from(op == BinOp::Eq);
                self.b.ins().icmp_imm_s(IntCC::Equal, same, want)
            } else {
                let order = self.rt("tarn_cmp_at", &[desc, x, y, here]);
                self.b.ins().icmp_imm_s(cc, order, 0)
            };
            return self.bool(flag);
        }
        let (x, y) = (x[0], y[0]);
        let flag = match ty {
            Ty::Int | Ty::Bool | Ty::Unit | Ty::Never => self.b.ins().icmp(cc, x, y),
            _ if self.g.all_small(ty) => self.b.ins().icmp(cc, x, y),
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
        args: &[Words],
        span: Option<Span>,
    ) -> Words {
        use Intrinsic::*;
        // The first word of each argument: all of it, for every argument
        // that is not of a type parameter's type.
        let a: Words = args.iter().map(|w| w[0]).collect();
        let pos = |cx: &mut Self| match span {
            Some(span) => cx.pos(span),
            None => cx.iconst(0),
        };
        let unit = |cx: &mut Self, name: &'static str, args: &[ir::Value]| {
            cx.rt(name, args);
            cx.iconst(0)
        };
        let float1 = |cx: &mut Self, name: &'static str| cx.rt(name, &[a[0]]);
        let flat = targs.first().is_some_and(|t| self.flat(t));
        let v = match which {
            // The operations on a value of any type, for one that lies in
            // several words: the runtime is given its address.
            Str | Repr if flat => {
                let desc = self.desc(&targs[0]);
                let at = self.spill(0, &args[0]);
                let quoted = self.iconst(i64::from(which == Repr));
                let here = pos(self);
                self.rt("tarn_text_at", &[desc, at, quoted, here])
            }
            Same if flat => {
                let desc = self.desc(&targs[0]);
                let (x, y) = (self.spill(0, &args[0]), self.spill(1, &args[1]));
                let here = pos(self);
                self.rt("tarn_same_at", &[desc, x, y, here])
            }
            Hash if flat => {
                let desc = self.desc(&targs[0]);
                let at = self.spill(0, &args[0]);
                let here = pos(self);
                self.rt("tarn_hash_at", &[desc, at, here])
            }
            ListPush if flat => {
                // The list takes references of its own to the parts.
                let ty = targs[0].clone();
                let at = self.rt("tarn_list_reserve", &[a[0]]);
                self.incref(&args[1], &ty);
                self.store_words(&args[1], at, 0);
                let len = self.load(a[0], LIST_LEN);
                let len = self.b.ins().iadd_imm_s(len, 1);
                self.store(len, a[0], LIST_LEN);
                self.iconst(0)
            }
            ListCopies => {
                // The runtime reads the item where it lies, whatever its
                // size, and takes the list's references to it.
                let desc = self.desc(&Ty::List(Box::new(targs[0].clone())));
                let at = self.spill(0, &args[1]);
                self.rt("tarn_list_copies", &[desc, a[0], at])
            }
            ListTakeLast if flat => {
                let n = self.size(&targs[0]);
                let at = self.rt("tarn_list_drop_last", &[a[0]]);
                return self.load_words(at, 0, n);
            }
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
                    self.incref(&a[..1], ty);
                    return vec![a[0]];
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
        };
        vec![v]
    }
}
