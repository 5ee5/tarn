//! The checked program: names resolved, types known, sugar removed.
//!
//! This is what both backends run. The interpreter walks it directly; the
//! native backend first makes one copy of each generic function per set of
//! type arguments.

use crate::source::Span;
use crate::types::{AdtId, Ty};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FnId(pub u32);
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LocalId(pub u32);

#[derive(Default)]
pub struct Program {
    pub fns: Vec<Function>,
    pub adts: Vec<Adt>,
    /// The function that runs the program and returns its exit status.
    /// Absent when the root module has no usable `main`.
    pub entry: Option<FnId>,
    pub tests: Vec<Test>,
    pub lang: Lang,
}

/// Items of the standard library that the compiler itself refers to.
#[derive(Default, Clone)]
pub struct Lang {
    pub option: Option<AdtId>,
    pub result: Option<AdtId>,
    pub map: Option<AdtId>,
    /// `Map` hooks for the universal operations: equality, text, hashing.
    pub map_eq: Option<FnId>,
    pub map_text: Option<FnId>,
    pub map_hash: Option<FnId>,
    /// Builds the `World` handed to `main`.
    pub real_world: Option<FnId>,
}

pub struct Test {
    pub name: String,
    pub func: FnId,
    pub span: Span,
}

pub struct Adt {
    pub name: String,
    pub module: u32,
    pub public: bool,
    pub type_params: Vec<std::rc::Rc<str>>,
    pub kind: AdtKind,
    pub span: Span,
}

pub enum AdtKind {
    Struct(Vec<Field>),
    Enum(Vec<Variant>),
}

pub struct Field {
    pub name: String,
    pub ty: Ty,
    pub mutable: bool,
    pub public: bool,
    pub span: Span,
}

pub struct Variant {
    pub name: String,
    pub fields: Vec<Ty>,
    pub span: Span,
}

impl Adt {
    pub fn fields(&self) -> &[Field] {
        match &self.kind {
            AdtKind::Struct(f) => f,
            AdtKind::Enum(_) => &[],
        }
    }

    pub fn variants(&self) -> &[Variant] {
        match &self.kind {
            AdtKind::Enum(v) => v,
            AdtKind::Struct(_) => &[],
        }
    }
}

pub struct Function {
    /// For messages: `main`, `Stack.push`, `<lambda>`.
    pub name: String,
    pub module: u32,
    /// Code of the standard library reports errors at the call that entered
    /// the library (SPEC 12).
    pub is_std: bool,
    pub public: bool,
    /// Type parameters, the owner type's first.
    pub type_params: Vec<std::rc::Rc<str>>,
    /// The locals of a lambda that receive the captured values, in the
    /// order of [`ExprKind::Lambda::captures`].
    pub captures: Vec<LocalId>,
    /// The parameters are the first `params` locals.
    pub params: u32,
    pub param_types: Vec<Ty>,
    pub ret: Ty,
    pub locals: Vec<Local>,
    pub body: Option<Expr>,
    pub intrinsic: Option<Intrinsic>,
    pub span: Span,
}

pub struct Local {
    pub name: String,
    pub ty: Ty,
    pub mutable: bool,
}

/// Functions implemented by the backends rather than in Tarn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Intrinsic {
    Panic,
    Str,
    Repr,
    Same,
    Hash,
    Caller,
    IntToFloat,
    WrapAdd,
    WrapSub,
    WrapMul,
    FloatAbs,
    FloatFloor,
    FloatCeil,
    FloatRound,
    FloatTrunc,
    FloatSqrt,
    FloatPow,
    FloatExp,
    FloatLn,
    FloatSin,
    FloatCos,
    FloatToIntRaw,
    FloatFixedRaw,
    StrLen,
    StrSub,
    StrPack,
    StrConcatAll,
    StrParseFloatRaw,
    StrFind,
    ListLen,
    ListPush,
    ListTakeLast,
    ListTruncate,
    ListCopies,
    SysWrite,
    SysFlush,
    SysRead,
    SysErrno,
    FsRead,
    FsWrite,
    FsKind,
    FsList,
    FsMkdir,
    FsRemove,
    ProcRun,
    ProcOut,
    ProcErr,
    ClockNow,
    ClockSleep,
    EnvGet,
    ArgCount,
    ArgAt,
}

impl Intrinsic {
    /// The intrinsic declared by a function without a body in the standard
    /// library, by its qualified name.
    pub fn by_name(name: &str) -> Option<Intrinsic> {
        use Intrinsic::*;
        Some(match name {
            "panic" => Panic,
            "str" => Str,
            "repr" => Repr,
            "same" => Same,
            "hash" => Hash,
            "caller" => Caller,
            "Int.to_float" => IntToFloat,
            "Int.wrap_add" => WrapAdd,
            "Int.wrap_sub" => WrapSub,
            "Int.wrap_mul" => WrapMul,
            "Float.abs" => FloatAbs,
            "Float.floor" => FloatFloor,
            "Float.ceil" => FloatCeil,
            "Float.round" => FloatRound,
            "Float.trunc" => FloatTrunc,
            "Float.sqrt" => FloatSqrt,
            "Float.pow" => FloatPow,
            "Float.exp" => FloatExp,
            "Float.ln" => FloatLn,
            "Float.sin" => FloatSin,
            "Float.cos" => FloatCos,
            "Float.to_int_raw" => FloatToIntRaw,
            "Float.fixed_raw" => FloatFixedRaw,
            "Str.len" => StrLen,
            "Str.sub" => StrSub,
            "Str.pack" => StrPack,
            "Str.concat_all" => StrConcatAll,
            "Str.parse_float_raw" => StrParseFloatRaw,
            "Str.find_from" => StrFind,
            "List.len" => ListLen,
            "List.push" => ListPush,
            "List.take_last" => ListTakeLast,
            "List.truncate" => ListTruncate,
            "List.copies" => ListCopies,
            "sys_write" => SysWrite,
            "sys_flush" => SysFlush,
            "sys_read" => SysRead,
            "sys_errno" => SysErrno,
            "fs_read" => FsRead,
            "fs_write" => FsWrite,
            "fs_kind" => FsKind,
            "fs_list" => FsList,
            "fs_mkdir" => FsMkdir,
            "fs_remove" => FsRemove,
            "proc_run" => ProcRun,
            "proc_out" => ProcOut,
            "proc_err" => ProcErr,
            "clock_now" => ClockNow,
            "clock_sleep" => ClockSleep,
            "env_get" => EnvGet,
            "arg_count" => ArgCount,
            "arg_at" => ArgAt,
            _ => return None,
        })
    }
}

#[derive(Clone)]
pub struct Expr {
    pub kind: ExprKind,
    pub ty: Ty,
    pub span: Span,
}

#[derive(Clone)]
pub enum ExprKind {
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(std::rc::Rc<[u8]>),
    Unit,
    Local(LocalId),
    /// A named function used as a value.
    FnRef {
        func: FnId,
        targs: Vec<Ty>,
    },
    Call {
        func: FnId,
        targs: Vec<Ty>,
        args: Vec<Expr>,
    },
    CallValue {
        callee: Box<Expr>,
        args: Vec<Expr>,
    },
    Tuple(Vec<Expr>),
    TupleField(Box<Expr>, u32),
    List(Vec<Expr>),
    /// Fields in the order written, each with its index in the declaration.
    Struct {
        adt: AdtId,
        fields: Vec<(u32, Expr)>,
    },
    Variant {
        adt: AdtId,
        variant: u32,
        args: Vec<Expr>,
    },
    Field(Box<Expr>, u32),
    /// `list[i]` or `str[i]`, by the type of the base.
    Index(Box<Expr>, Box<Expr>),
    Unary(UnOp, Box<Expr>),
    /// The operand type decides the operation; both operands have it.
    Binary(BinOp, Box<Expr>, Box<Expr>),
    /// The pieces are strings; the result is their concatenation.
    Concat(Vec<Expr>),
    If(Box<Expr>, Box<Expr>, Box<Expr>),
    Match {
        scrutinee: Box<Expr>,
        arms: Vec<Arm>,
    },
    Block(Vec<Stmt>, Option<Box<Expr>>),
    While(Box<Expr>, Box<Expr>),
    /// `for local in start..end`; the bounds are evaluated once.
    ForRange {
        local: LocalId,
        start: Box<Expr>,
        end: Box<Expr>,
        inclusive: bool,
        body: Box<Expr>,
    },
    /// `for pat in list`: by index, reading the length before each element.
    ForList {
        pat: Pat,
        list: Box<Expr>,
        body: Box<Expr>,
    },
    Break,
    Continue,
    Return(Option<Box<Expr>>),
    /// A lambda: the lifted function and the locals whose values it copies.
    Lambda {
        func: FnId,
        captures: Vec<LocalId>,
    },
}

#[derive(Clone)]
pub enum Stmt {
    Expr(Expr),
    /// `let pat = value`, with the `else` block of a refutable pattern.
    Let {
        pat: Pat,
        value: Expr,
        else_: Option<Expr>,
    },
    Assign {
        place: Place,
        value: Expr,
    },
}

#[derive(Clone)]
pub enum Place {
    Local(LocalId),
    Field(Expr, u32),
    Index(Expr, Expr),
}

#[derive(Clone)]
pub struct Arm {
    pub pat: Pat,
    pub guard: Option<Expr>,
    pub body: Expr,
}

#[derive(Clone, Debug)]
pub enum Pat {
    Wild,
    Bind(LocalId),
    Int(i64),
    Str(std::rc::Rc<[u8]>),
    Bool(bool),
    Variant {
        adt: AdtId,
        variant: u32,
        args: Vec<Pat>,
    },
    Tuple(Vec<Pat>),
    Or(Vec<Pat>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Not,
    BitNot,
}

pub use crate::ast::BinOp;

impl Expr {
    /// Calls `f` on each direct sub-expression, in evaluation order.
    pub fn each_child_mut(&mut self, f: &mut dyn FnMut(&mut Expr)) {
        match &mut self.kind {
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Str(_)
            | ExprKind::Unit
            | ExprKind::Local(_)
            | ExprKind::FnRef { .. }
            | ExprKind::Break
            | ExprKind::Continue
            | ExprKind::Lambda { .. }
            | ExprKind::Return(None) => {}
            ExprKind::Call { args, .. } | ExprKind::Variant { args, .. } => {
                args.iter_mut().for_each(f)
            }
            ExprKind::CallValue { callee, args } => {
                f(callee);
                args.iter_mut().for_each(f);
            }
            ExprKind::Tuple(items) | ExprKind::List(items) | ExprKind::Concat(items) => {
                items.iter_mut().for_each(f)
            }
            ExprKind::TupleField(e, _)
            | ExprKind::Field(e, _)
            | ExprKind::Unary(_, e)
            | ExprKind::Return(Some(e)) => f(e),
            ExprKind::Struct { fields, .. } => fields.iter_mut().for_each(|(_, e)| f(e)),
            ExprKind::Index(a, b) | ExprKind::Binary(_, a, b) | ExprKind::While(a, b) => {
                f(a);
                f(b);
            }
            ExprKind::If(a, b, c) => {
                f(a);
                f(b);
                f(c);
            }
            ExprKind::Match { scrutinee, arms } => {
                f(scrutinee);
                for arm in arms {
                    if let Some(g) = &mut arm.guard {
                        f(g);
                    }
                    f(&mut arm.body);
                }
            }
            ExprKind::Block(stmts, tail) => {
                for s in stmts {
                    match s {
                        Stmt::Expr(e) => f(e),
                        Stmt::Let { value, else_, .. } => {
                            f(value);
                            if let Some(e) = else_ {
                                f(e);
                            }
                        }
                        Stmt::Assign { place, value } => {
                            match place {
                                Place::Local(_) => {}
                                Place::Field(e, _) => f(e),
                                Place::Index(a, b) => {
                                    f(a);
                                    f(b);
                                }
                            }
                            f(value);
                        }
                    }
                }
                if let Some(e) = tail {
                    f(e);
                }
            }
            ExprKind::ForRange {
                start, end, body, ..
            } => {
                f(start);
                f(end);
                f(body);
            }
            ExprKind::ForList { list, body, .. } => {
                f(list);
                f(body);
            }
        }
    }

    /// The same, without changing anything.
    pub fn each_child<'e>(&'e self, f: &mut dyn FnMut(&'e Expr)) {
        match &self.kind {
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Str(_)
            | ExprKind::Unit
            | ExprKind::Local(_)
            | ExprKind::FnRef { .. }
            | ExprKind::Break
            | ExprKind::Continue
            | ExprKind::Lambda { .. }
            | ExprKind::Return(None) => {}
            ExprKind::Call { args, .. } | ExprKind::Variant { args, .. } => args.iter().for_each(f),
            ExprKind::CallValue { callee, args } => {
                f(callee);
                args.iter().for_each(f);
            }
            ExprKind::Tuple(items) | ExprKind::List(items) | ExprKind::Concat(items) => {
                items.iter().for_each(f)
            }
            ExprKind::TupleField(e, _)
            | ExprKind::Field(e, _)
            | ExprKind::Unary(_, e)
            | ExprKind::Return(Some(e)) => f(e),
            ExprKind::Struct { fields, .. } => fields.iter().for_each(|(_, e)| f(e)),
            ExprKind::Index(a, b) | ExprKind::Binary(_, a, b) | ExprKind::While(a, b) => {
                f(a);
                f(b);
            }
            ExprKind::If(a, b, c) => {
                f(a);
                f(b);
                f(c);
            }
            ExprKind::Match { scrutinee, arms } => {
                f(scrutinee);
                for arm in arms {
                    if let Some(g) = &arm.guard {
                        f(g);
                    }
                    f(&arm.body);
                }
            }
            ExprKind::Block(stmts, tail) => {
                for s in stmts {
                    match s {
                        Stmt::Expr(e) => f(e),
                        Stmt::Let { value, else_, .. } => {
                            f(value);
                            if let Some(e) = else_ {
                                f(e);
                            }
                        }
                        Stmt::Assign { place, value } => {
                            match place {
                                Place::Local(_) => {}
                                Place::Field(e, _) => f(e),
                                Place::Index(a, b) => {
                                    f(a);
                                    f(b);
                                }
                            }
                            f(value);
                        }
                    }
                }
                if let Some(e) = tail {
                    f(e);
                }
            }
            ExprKind::ForRange {
                start, end, body, ..
            } => {
                f(start);
                f(end);
                f(body);
            }
            ExprKind::ForList { list, body, .. } => {
                f(list);
                f(body);
            }
        }
    }

    /// Calls `f` on this expression and everything inside it, without
    /// changing anything.
    pub fn walk<'e>(&'e self, f: &mut dyn FnMut(&'e Expr)) {
        f(self);
        self.each_child(&mut |e| e.walk(f));
    }

    /// Calls `f` on this expression and everything inside it.
    pub fn walk_mut(&mut self, f: &mut dyn FnMut(&mut Expr)) {
        f(self);
        self.each_child_mut(&mut |e| e.walk_mut(f));
    }
}
