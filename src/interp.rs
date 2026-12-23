//! The reference interpreter: it walks the checked tree (`hir`).
//!
//! Values describe themselves (a struct value knows its type, a list its
//! length), so the interpreter never looks at static types. It is written to
//! be obviously right rather than fast: the native backend is tested against
//! it.

use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::io::{Read, Write};
use std::rc::Rc;

use crate::beneath;
use crate::hir::{
    BinOp, Expr, ExprKind, FnId, Function, Intrinsic, Pat, Place, Program, Stmt, UnOp,
};
use crate::source::{SourceMap, Span};
use crate::text::{self, Sink};
use crate::types::AdtId;

/// How much native stack is kept free when a program is stopped with the
/// `stack overflow` error.
const STACK_MARGIN: usize = 16 << 20;

/// Standard output is collected and written in pieces of about this size.
const OUT_BUFFER: usize = 1 << 16;

#[derive(Clone)]
pub enum Value {
    Unit,
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(Rc<[u8]>),
    List(Rc<ListObj>),
    Tuple(Rc<TupleObj>),
    Struct(Rc<StructObj>),
    /// A value of a variant without fields. All of them are one object.
    Tag(AdtId, u32),
    Enum(Rc<EnumObj>),
    Fn(Rc<FnObj>),
}

pub struct ListObj(pub RefCell<Vec<Value>>);
pub struct TupleObj(pub Vec<Value>);
pub struct StructObj {
    pub adt: AdtId,
    pub fields: RefCell<Vec<Value>>,
}
pub struct EnumObj {
    pub adt: AdtId,
    pub variant: u32,
    pub fields: Vec<Value>,
}
pub struct FnObj {
    pub func: FnId,
    pub captured: Vec<Value>,
}

// Dropping a long chain of objects (a linked list of a million nodes) must
// not recurse once per object. The contents of a dying object are moved to a
// queue, and the outermost drop empties the queue in a loop.
thread_local! {
    static GRAVEYARD: RefCell<Vec<Vec<Value>>> = const { RefCell::new(Vec::new()) };
    static BURYING: Cell<bool> = const { Cell::new(false) };
}

fn bury(values: Vec<Value>) {
    if values.iter().all(|v| !v.is_object()) {
        return;
    }
    let mut values = Some(values);
    let queued = GRAVEYARD.try_with(|g| g.borrow_mut().push(values.take().unwrap_or_default()));
    if queued.is_err() {
        // The thread is ending and its queue is gone: drop directly.
        return;
    }
    if BURYING.try_with(|b| b.replace(true)).unwrap_or(true) {
        return;
    }
    while let Ok(Some(next)) = GRAVEYARD.try_with(|g| g.borrow_mut().pop()) {
        drop(next);
    }
    let _ = BURYING.try_with(|b| b.set(false));
}

/// The number of an error of the system. 5 is EIO: an error the system
/// gave no number for.
fn os_number(e: &std::io::Error) -> i64 {
    i64::from(e.raw_os_error().unwrap_or(5))
}

/// The place a path of a restricted file system stands for: the directory
/// it is restricted to, open, and the path to look up beneath it.
struct Beneath {
    dir: i32,
    /// Ends in a zero byte.
    path: Vec<u8>,
}

impl Beneath {
    /// Opens the directories of a jail, each beneath the one before, in
    /// the steps of `place` in `runtime/src/fs.rs`. `None` for an empty
    /// jail: the path is then one of the system. The error is an error
    /// number; a text with a zero byte in it names nothing, which is 5.
    fn open(jail: &Value, path: &Value) -> Result<Option<Beneath>, i64> {
        fn c_string(text: &[u8]) -> Option<Vec<u8>> {
            if text.contains(&0) {
                return None;
            }
            let mut out = text.to_vec();
            out.push(0);
            Some(out)
        }
        let jail = jail.items().0.borrow();
        let mut dir: Option<i32> = None;
        let give_up = |dir: Option<i32>| {
            if let Some(d) = dir {
                beneath::close(d);
            }
        };
        for root in jail.iter() {
            let Some(root) = c_string(root.text()) else {
                give_up(dir);
                return Err(5);
            };
            // SAFETY: the path ends in a zero byte, and `dir` is open.
            let fd = unsafe {
                match dir {
                    None => beneath::first(root.as_ptr()),
                    Some(d) => beneath::inner(d, root.as_ptr()),
                }
            };
            if fd < 0 {
                return Err(-fd as i64);
            }
            dir = Some(fd as i32);
        }
        let Some(dir) = dir else {
            return Ok(None);
        };
        match c_string(path.text()) {
            Some(path) => Ok(Some(Beneath { dir, path })),
            None => {
                give_up(Some(dir));
                Err(5)
            }
        }
    }

    /// Opens the path beneath the directory.
    fn file(&self, flags: usize) -> Result<std::fs::File, i64> {
        use std::os::fd::FromRawFd;
        // SAFETY: the path ends in a zero byte, and the directory is open.
        // The mode is that of a new file, and may only be given for one.
        let mode = if flags & beneath::O_CREAT != 0 {
            0o666
        } else {
            0
        };
        let fd = unsafe { beneath::open(self.dir, self.path.as_ptr(), flags, mode) };
        if fd < 0 {
            return Err(-fd as i64);
        }
        // SAFETY: the descriptor was just opened and is nobody else's.
        Ok(unsafe { std::fs::File::from_raw_fd(fd as i32) })
    }
}

impl Drop for Beneath {
    fn drop(&mut self) {
        beneath::close(self.dir);
    }
}

impl Drop for ListObj {
    fn drop(&mut self) {
        bury(std::mem::take(self.0.get_mut()));
    }
}

impl Drop for TupleObj {
    fn drop(&mut self) {
        bury(std::mem::take(&mut self.0));
    }
}

impl Drop for StructObj {
    fn drop(&mut self) {
        bury(std::mem::take(self.fields.get_mut()));
    }
}

impl Drop for EnumObj {
    fn drop(&mut self) {
        bury(std::mem::take(&mut self.fields));
    }
}

impl Drop for FnObj {
    fn drop(&mut self) {
        bury(std::mem::take(&mut self.captured));
    }
}

impl Value {
    pub fn str(text: &str) -> Value {
        Value::Str(Rc::from(text.as_bytes()))
    }

    pub fn bytes(bytes: Vec<u8>) -> Value {
        Value::Str(Rc::from(bytes))
    }

    pub fn list(items: Vec<Value>) -> Value {
        Value::List(Rc::new(ListObj(RefCell::new(items))))
    }

    fn is_object(&self) -> bool {
        !matches!(
            self,
            Value::Unit
                | Value::Int(_)
                | Value::Float(_)
                | Value::Bool(_)
                | Value::Tag(..)
                | Value::Str(_)
        )
    }

    // The checker guarantees the types; a mismatch here is a bug in it.
    fn int(&self) -> i64 {
        match self {
            Value::Int(v) => *v,
            _ => unreachable!("the checker promised an Int"),
        }
    }

    fn float(&self) -> f64 {
        match self {
            Value::Float(v) => *v,
            _ => unreachable!("the checker promised a Float"),
        }
    }

    fn bool(&self) -> bool {
        match self {
            Value::Bool(v) => *v,
            _ => unreachable!("the checker promised a Bool"),
        }
    }

    fn text(&self) -> &Rc<[u8]> {
        match self {
            Value::Str(s) => s,
            _ => unreachable!("the checker promised a Str"),
        }
    }

    fn items(&self) -> &Rc<ListObj> {
        match self {
            Value::List(l) => l,
            _ => unreachable!("the checker promised a List"),
        }
    }
}

impl Sink for Vec<u8> {
    fn put(&mut self, bytes: &[u8]) {
        self.extend_from_slice(bytes);
    }
}

/// A runtime error (SPEC 12): the message and where the program was.
#[derive(Debug, Clone)]
pub struct RuntimeError {
    pub message: String,
    pub span: Span,
}

/// Why evaluation of an expression did not produce a value.
enum Ctl {
    Break,
    Continue,
    Return(Value),
    Error(Box<RuntimeError>),
}

type Res<T = Value> = Result<T, Ctl>;

/// Where an operation happens: its position, and whether the code around it
/// belongs to the standard library, whose errors are reported at the call
/// that entered it.
#[derive(Clone, Copy)]
struct At {
    is_std: bool,
    span: Span,
}

struct Frame {
    locals: Vec<Value>,
    is_std: bool,
}

pub struct Interp<'p> {
    program: &'p Program,
    map: &'p SourceMap,
    args: Vec<Vec<u8>>,
    /// One function object for each named function used as a value.
    fn_values: Vec<Option<Value>>,
    /// The innermost active call from user code into the standard library.
    entry: Span,
    /// The lowest stack address the program may reach.
    stack_floor: usize,
    errno: i64,
    proc_out: Rc<[u8]>,
    proc_err: Rc<[u8]>,
    out: Vec<u8>,
    /// Read standard input a line at a time, leaving the rest for whoever
    /// shares it with the program (the interactive session).
    line_input: bool,
}

/// What an interactive session keeps between its steps, while the program
/// itself grows.
#[derive(Default)]
pub struct State {
    fn_values: Vec<Option<Value>>,
    errno: i64,
    proc_out: Option<Rc<[u8]>>,
    proc_err: Option<Rc<[u8]>>,
}

impl<'p> Interp<'p> {
    /// The program runs on the thread that calls this, and may use its
    /// stack down to a margin (see `stack::with_stack`).
    pub fn new(program: &'p Program, map: &'p SourceMap, args: Vec<Vec<u8>>) -> Interp<'p> {
        Interp {
            program,
            map,
            args,
            fn_values: vec![None; program.fns.len()],
            entry: Span::new(crate::source::FileId(0), 0, 0),
            stack_floor: crate::stack::floor(STACK_MARGIN),
            errno: 0,
            proc_out: Rc::from(&b""[..]),
            proc_err: Rc::from(&b""[..]),
            out: Vec::new(),
            line_input: false,
        }
    }

    /// Continues a session: `program` may have more functions than it had
    /// when `state` was saved, but the ones it had keep their numbers.
    pub fn with_state(
        program: &'p Program,
        map: &'p SourceMap,
        args: Vec<String>,
        state: State,
    ) -> Interp<'p> {
        let args = args.into_iter().map(String::into_bytes).collect();
        let mut machine = Interp::new(program, map, args);
        machine.line_input = true;
        machine.fn_values = state.fn_values;
        machine.fn_values.resize(program.fns.len(), None);
        machine.errno = state.errno;
        if let Some(out) = state.proc_out {
            machine.proc_out = out;
        }
        if let Some(err) = state.proc_err {
            machine.proc_err = err;
        }
        machine
    }

    pub fn into_state(mut self) -> State {
        self.flush();
        State {
            fn_values: std::mem::take(&mut self.fn_values),
            errno: self.errno,
            proc_out: Some(self.proc_out.clone()),
            proc_err: Some(self.proc_err.clone()),
        }
    }

    /// Runs the program and returns its exit status.
    pub fn run_entry(&mut self) -> Result<i64, RuntimeError> {
        let Some(entry) = self.program.entry else {
            return Ok(0);
        };
        let status = self.run_fn(entry, Vec::new()).map(|v| v.int());
        self.flush();
        status
    }

    pub fn run_fn(&mut self, func: FnId, args: Vec<Value>) -> Result<Value, RuntimeError> {
        let span = self.program.fns[func.0 as usize].span;
        let result = self.call(func, args, &[], false, span);
        self.finish(result)
    }

    /// Runs a function and also returns its local variables as it left them.
    pub fn run_fn_keeping_locals(
        &mut self,
        func: FnId,
        args: Vec<Value>,
    ) -> (Result<Value, RuntimeError>, Vec<Value>) {
        let program = self.program;
        let f = &program.fns[func.0 as usize];
        let mut frame = Frame {
            locals: vec![Value::Unit; f.locals.len()],
            is_std: f.is_std,
        };
        for (slot, a) in frame.locals.iter_mut().zip(args) {
            *slot = a;
        }
        let result = match &f.body {
            Some(body) => self.eval(&mut frame, body),
            None => Ok(Value::Unit),
        };
        (self.finish(result), frame.locals)
    }

    fn finish(&mut self, result: Res) -> Result<Value, RuntimeError> {
        match result {
            Ok(v) | Err(Ctl::Return(v)) => Ok(v),
            Err(Ctl::Error(e)) => Err(*e),
            Err(Ctl::Break | Ctl::Continue) => {
                unreachable!("the checker keeps `break` inside loops")
            }
        }
    }

    /// Writes out what the program printed so far.
    pub fn flush(&mut self) {
        if !self.out.is_empty() {
            let mut stdout = std::io::stdout().lock();
            let _ = stdout.write_all(&self.out);
            let _ = stdout.flush();
            self.out.clear();
        }
    }

    /// `path:line:column` of a position.
    pub fn position(&self, span: Span) -> String {
        let file = self.map.file(span.file);
        let (line, col) = file.line_col(span.lo);
        format!("{}:{line}:{col}", file.path)
    }

    /// The report of a runtime error, as it is written to standard error.
    pub fn report(&self, e: &RuntimeError) -> String {
        format!(
            "runtime error: {}\n  at {}\n",
            e.message,
            self.position(e.span)
        )
    }

    /// The text of a value, as `str` gives it.
    pub fn show(&mut self, value: &Value, quoted: bool) -> Result<String, RuntimeError> {
        let at = At {
            is_std: true,
            span: self.entry,
        };
        let mut out = Vec::new();
        match self.write_text(value, quoted, &mut out, at) {
            Ok(()) => Ok(String::from_utf8_lossy(&out).into_owned()),
            Err(Ctl::Error(e)) => Err(*e),
            Err(_) => unreachable!("only errors leave the text of a value"),
        }
    }

    // ---- Errors ----

    fn error(&self, at: At, message: impl Into<String>) -> Ctl {
        let span = if at.is_std { self.entry } else { at.span };
        Ctl::Error(Box::new(RuntimeError {
            message: message.into(),
            span,
        }))
    }

    #[inline]
    fn check_stack(&self, at: At) -> Res<()> {
        let here = 0u8;
        if (&here as *const u8 as usize) < self.stack_floor {
            return Err(self.error(at, "stack overflow"));
        }
        Ok(())
    }

    // ---- Calls ----

    fn fn_value(&mut self, func: FnId) -> Value {
        let slot = &mut self.fn_values[func.0 as usize];
        slot.get_or_insert_with(|| {
            Value::Fn(Rc::new(FnObj {
                func,
                captured: Vec::new(),
            }))
        })
        .clone()
    }

    fn call(
        &mut self,
        func: FnId,
        args: Vec<Value>,
        captured: &[Value],
        from_std: bool,
        span: Span,
    ) -> Res {
        let program = self.program;
        let f = &program.fns[func.0 as usize];
        // A call from user code into the library becomes the position that
        // errors inside the library are reported at.
        let entered = !from_std && f.is_std;
        let saved = self.entry;
        if entered {
            self.entry = span;
        }
        let result = match f.intrinsic {
            Some(i) => self.intrinsic(i, args),
            None => self.invoke(
                f,
                args,
                captured,
                At {
                    is_std: from_std,
                    span,
                },
            ),
        };
        if entered {
            self.entry = saved;
        }
        result
    }

    fn invoke(&mut self, f: &'p Function, args: Vec<Value>, captured: &[Value], at: At) -> Res {
        self.check_stack(at)?;
        let Some(body) = &f.body else {
            return Err(self.error(at, format!("internal error: `{}` has no code", f.name)));
        };
        let mut frame = Frame {
            locals: vec![Value::Unit; f.locals.len()],
            is_std: f.is_std,
        };
        for (slot, a) in frame.locals.iter_mut().zip(args) {
            *slot = a;
        }
        for (slot, v) in f.captures.iter().zip(captured) {
            frame.locals[slot.0 as usize] = v.clone();
        }
        match self.eval(&mut frame, body) {
            Ok(v) | Err(Ctl::Return(v)) => Ok(v),
            Err(other) => Err(other),
        }
    }

    // ---- Expressions ----

    fn eval_all(&mut self, fr: &mut Frame, exprs: &'p [Expr]) -> Res<Vec<Value>> {
        let mut values = Vec::with_capacity(exprs.len());
        for e in exprs {
            values.push(self.eval(fr, e)?);
        }
        Ok(values)
    }

    fn eval(&mut self, fr: &mut Frame, e: &'p Expr) -> Res {
        let at = At {
            is_std: fr.is_std,
            span: e.span,
        };
        match &e.kind {
            ExprKind::Int(v) => Ok(Value::Int(*v)),
            ExprKind::Float(v) => Ok(Value::Float(*v)),
            ExprKind::Bool(v) => Ok(Value::Bool(*v)),
            ExprKind::Str(s) => Ok(Value::Str(s.clone())),
            ExprKind::Unit => Ok(Value::Unit),
            ExprKind::Local(id) => Ok(fr.locals[id.0 as usize].clone()),
            ExprKind::FnRef { func, .. } => Ok(self.fn_value(*func)),
            ExprKind::Call { func, args, .. } => {
                let args = self.eval_all(fr, args)?;
                self.call(*func, args, &[], fr.is_std, e.span)
            }
            ExprKind::CallValue { callee, args } => {
                let callee = self.eval(fr, callee)?;
                let args = self.eval_all(fr, args)?;
                let Value::Fn(obj) = callee else {
                    unreachable!("the checker promised a function")
                };
                self.call(obj.func, args, &obj.captured, fr.is_std, e.span)
            }
            ExprKind::Tuple(items) => {
                let items = self.eval_all(fr, items)?;
                Ok(Value::Tuple(Rc::new(TupleObj(items))))
            }
            ExprKind::TupleField(base, index) => match self.eval(fr, base)? {
                Value::Tuple(t) => Ok(t.0[*index as usize].clone()),
                _ => unreachable!("the checker promised a tuple"),
            },
            ExprKind::List(items) => Ok(Value::list(self.eval_all(fr, items)?)),
            ExprKind::Struct { adt, fields } => {
                let count = self.program.adts[adt.0 as usize].fields().len();
                let mut values = vec![Value::Unit; count];
                for (index, value) in fields {
                    values[*index as usize] = self.eval(fr, value)?;
                }
                Ok(Value::Struct(Rc::new(StructObj {
                    adt: *adt,
                    fields: RefCell::new(values),
                })))
            }
            ExprKind::Variant { adt, variant, args } => {
                if args.is_empty() {
                    return Ok(Value::Tag(*adt, *variant));
                }
                let fields = self.eval_all(fr, args)?;
                Ok(Value::Enum(Rc::new(EnumObj {
                    adt: *adt,
                    variant: *variant,
                    fields,
                })))
            }
            ExprKind::Field(base, index) => match self.eval(fr, base)? {
                Value::Struct(s) => Ok(s.fields.borrow()[*index as usize].clone()),
                _ => unreachable!("the checker promised a struct"),
            },
            ExprKind::Index(base, index) => {
                let base = self.eval(fr, base)?;
                let index = self.eval(fr, index)?.int();
                self.index(&base, index, at)
            }
            ExprKind::Unary(op, operand) => {
                let v = self.eval(fr, operand)?;
                match (op, v) {
                    (UnOp::Neg, Value::Int(v)) => match v.checked_neg() {
                        Some(n) => Ok(Value::Int(n)),
                        None => Err(self.error(at, "integer overflow in `-`")),
                    },
                    (UnOp::Neg, Value::Float(v)) => Ok(Value::Float(-v)),
                    (UnOp::Not, Value::Bool(v)) => Ok(Value::Bool(!v)),
                    (UnOp::BitNot, Value::Int(v)) => Ok(Value::Int(!v)),
                    _ => unreachable!("the checker promised a fitting operand"),
                }
            }
            ExprKind::Binary(BinOp::And, l, r) => {
                if !self.eval(fr, l)?.bool() {
                    return Ok(Value::Bool(false));
                }
                self.eval(fr, r)
            }
            ExprKind::Binary(BinOp::Or, l, r) => {
                if self.eval(fr, l)?.bool() {
                    return Ok(Value::Bool(true));
                }
                self.eval(fr, r)
            }
            ExprKind::Binary(op, l, r) => {
                let l = self.eval(fr, l)?;
                let r = self.eval(fr, r)?;
                self.binary(*op, &l, &r, at)
            }
            ExprKind::Concat(parts) => {
                let mut out = Vec::new();
                for p in parts {
                    out.extend_from_slice(self.eval(fr, p)?.text());
                }
                Ok(Value::bytes(out))
            }
            ExprKind::If(cond, then, otherwise) => {
                if self.eval(fr, cond)?.bool() {
                    self.eval(fr, then)
                } else {
                    self.eval(fr, otherwise)
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                let value = self.eval(fr, scrutinee)?;
                for arm in arms {
                    if !bind(fr, &arm.pat, &value) {
                        continue;
                    }
                    if let Some(guard) = &arm.guard
                        && !self.eval(fr, guard)?.bool()
                    {
                        continue;
                    }
                    return self.eval(fr, &arm.body);
                }
                Err(self.error(at, "internal error: no arm of a `match` fits the value"))
            }
            ExprKind::Block(stmts, tail) => {
                for s in stmts {
                    self.stmt(fr, s)?;
                }
                match tail {
                    Some(e) => self.eval(fr, e),
                    None => Ok(Value::Unit),
                }
            }
            ExprKind::While(cond, body) => {
                while self.eval(fr, cond)?.bool() {
                    match self.eval(fr, body) {
                        Ok(_) | Err(Ctl::Continue) => {}
                        Err(Ctl::Break) => break,
                        Err(other) => return Err(other),
                    }
                }
                Ok(Value::Unit)
            }
            ExprKind::ForRange {
                local,
                start,
                end,
                inclusive,
                body,
            } => {
                let mut i = self.eval(fr, start)?.int();
                let end = self.eval(fr, end)?.int();
                while i < end || (*inclusive && i == end) {
                    fr.locals[local.0 as usize] = Value::Int(i);
                    match self.eval(fr, body) {
                        Ok(_) | Err(Ctl::Continue) => {}
                        Err(Ctl::Break) => break,
                        Err(other) => return Err(other),
                    }
                    // The last value of an inclusive range may be the
                    // largest Int there is.
                    match i.checked_add(1) {
                        Some(next) => i = next,
                        None => break,
                    }
                }
                Ok(Value::Unit)
            }
            ExprKind::ForList { pat, list, body } => {
                let list = self.eval(fr, list)?;
                let list = list.items();
                let mut i = 0;
                loop {
                    // The list may change while the loop runs: its length
                    // is read again before every element.
                    let Some(item) = list.0.borrow().get(i).cloned() else {
                        break;
                    };
                    bind(fr, pat, &item);
                    match self.eval(fr, body) {
                        Ok(_) | Err(Ctl::Continue) => {}
                        Err(Ctl::Break) => break,
                        Err(other) => return Err(other),
                    }
                    i += 1;
                }
                Ok(Value::Unit)
            }
            ExprKind::Break => Err(Ctl::Break),
            ExprKind::Continue => Err(Ctl::Continue),
            ExprKind::Return(value) => {
                let value = match value {
                    Some(v) => self.eval(fr, v)?,
                    None => Value::Unit,
                };
                Err(Ctl::Return(value))
            }
            ExprKind::Lambda { func, captures } => {
                let captured = captures
                    .iter()
                    .map(|c| fr.locals[c.0 as usize].clone())
                    .collect();
                Ok(Value::Fn(Rc::new(FnObj {
                    func: *func,
                    captured,
                })))
            }
        }
    }

    fn stmt(&mut self, fr: &mut Frame, s: &'p Stmt) -> Res<()> {
        match s {
            Stmt::Expr(e) => {
                self.eval(fr, e)?;
            }
            Stmt::Let { pat, value, else_ } => {
                let v = self.eval(fr, value)?;
                if !bind(fr, pat, &v)
                    && let Some(e) = else_
                {
                    // The block cannot finish: it returns, breaks or panics.
                    self.eval(fr, e)?;
                }
            }
            Stmt::Assign { place, value } => match place {
                Place::Local(id) => {
                    fr.locals[id.0 as usize] = self.eval(fr, value)?;
                }
                Place::Field(object, index) => {
                    let object = self.eval(fr, object)?;
                    let v = self.eval(fr, value)?;
                    match object {
                        Value::Struct(s) => s.fields.borrow_mut()[*index as usize] = v,
                        _ => unreachable!("the checker promised a struct"),
                    }
                }
                Place::Index(list, index) => {
                    let at = At {
                        is_std: fr.is_std,
                        span: list.span,
                    };
                    let list = self.eval(fr, list)?;
                    let i = self.eval(fr, index)?.int();
                    let v = self.eval(fr, value)?;
                    let list = list.items();
                    let len = list.0.borrow().len();
                    if i < 0 || i as usize >= len {
                        return Err(self.error(
                            at,
                            format!("index {i} is out of bounds for a list of length {len}"),
                        ));
                    }
                    // The old element is dropped only after the borrow ends.
                    let old = std::mem::replace(&mut list.0.borrow_mut()[i as usize], v);
                    drop(old);
                }
            },
        }
        Ok(())
    }

    fn index(&mut self, base: &Value, i: i64, at: At) -> Res {
        match base {
            Value::List(list) => {
                let list = list.0.borrow();
                match usize::try_from(i).ok().and_then(|i| list.get(i)) {
                    Some(v) => Ok(v.clone()),
                    None => Err(self.error(
                        at,
                        format!(
                            "index {i} is out of bounds for a list of length {}",
                            list.len()
                        ),
                    )),
                }
            }
            Value::Str(s) => match usize::try_from(i).ok().and_then(|i| s.get(i)) {
                Some(b) => Ok(Value::Int(i64::from(*b))),
                None => Err(self.error(
                    at,
                    format!(
                        "index {i} is out of bounds for a string of length {}",
                        s.len()
                    ),
                )),
            },
            _ => unreachable!("the checker promised a list or a string"),
        }
    }

    // ---- Operators ----

    fn binary(&mut self, op: BinOp, l: &Value, r: &Value, at: At) -> Res {
        let overflow = |me: &Self| me.error(at, format!("integer overflow in `{}`", op.symbol()));
        Ok(match (op, l, r) {
            (BinOp::Eq, ..) => Value::Bool(self.equal(l, r, at)?),
            (BinOp::Ne, ..) => Value::Bool(!self.equal(l, r, at)?),
            // Floats compare by the IEEE rules: every comparison with NaN
            // is false. Everything else has a total order.
            (BinOp::Lt, Value::Float(a), Value::Float(b)) => Value::Bool(a < b),
            (BinOp::Le, Value::Float(a), Value::Float(b)) => Value::Bool(a <= b),
            (BinOp::Gt, Value::Float(a), Value::Float(b)) => Value::Bool(a > b),
            (BinOp::Ge, Value::Float(a), Value::Float(b)) => Value::Bool(a >= b),
            (BinOp::Lt, ..) => Value::Bool(self.compare(l, r, at)? == Ordering::Less),
            (BinOp::Le, ..) => Value::Bool(self.compare(l, r, at)? != Ordering::Greater),
            (BinOp::Gt, ..) => Value::Bool(self.compare(l, r, at)? == Ordering::Greater),
            (BinOp::Ge, ..) => Value::Bool(self.compare(l, r, at)? != Ordering::Less),

            (BinOp::Add, Value::Int(a), Value::Int(b)) => {
                Value::Int(a.checked_add(*b).ok_or_else(|| overflow(self))?)
            }
            (BinOp::Sub, Value::Int(a), Value::Int(b)) => {
                Value::Int(a.checked_sub(*b).ok_or_else(|| overflow(self))?)
            }
            (BinOp::Mul, Value::Int(a), Value::Int(b)) => {
                Value::Int(a.checked_mul(*b).ok_or_else(|| overflow(self))?)
            }
            (BinOp::Div | BinOp::Rem, Value::Int(_), Value::Int(0)) => {
                return Err(self.error(at, "division by zero"));
            }
            (BinOp::Div, Value::Int(a), Value::Int(b)) => {
                Value::Int(a.checked_div(*b).ok_or_else(|| overflow(self))?)
            }
            (BinOp::Rem, Value::Int(a), Value::Int(b)) => {
                Value::Int(a.checked_rem(*b).ok_or_else(|| overflow(self))?)
            }
            (BinOp::Shl | BinOp::Shr, Value::Int(_), Value::Int(n)) if !(0..=63).contains(n) => {
                return Err(self.error(at, format!("shift count {n} is out of range")));
            }
            (BinOp::Shl, Value::Int(a), Value::Int(n)) => Value::Int(((*a as u64) << n) as i64),
            (BinOp::Shr, Value::Int(a), Value::Int(n)) => Value::Int(a >> n),
            (BinOp::BitAnd, Value::Int(a), Value::Int(b)) => Value::Int(a & b),
            (BinOp::BitOr, Value::Int(a), Value::Int(b)) => Value::Int(a | b),
            (BinOp::BitXor, Value::Int(a), Value::Int(b)) => Value::Int(a ^ b),

            (BinOp::Add, Value::Float(a), Value::Float(b)) => Value::Float(a + b),
            (BinOp::Sub, Value::Float(a), Value::Float(b)) => Value::Float(a - b),
            (BinOp::Mul, Value::Float(a), Value::Float(b)) => Value::Float(a * b),
            (BinOp::Div, Value::Float(a), Value::Float(b)) => Value::Float(a / b),
            (BinOp::Rem, Value::Float(a), Value::Float(b)) => Value::Float(a % b),

            (BinOp::Add, Value::Str(a), Value::Str(b)) => {
                let mut out = Vec::with_capacity(a.len() + b.len());
                out.extend_from_slice(a);
                out.extend_from_slice(b);
                Value::bytes(out)
            }
            _ => unreachable!("the checker promised fitting operands"),
        })
    }

    // ---- The universal operations (SPEC 10) ----

    fn is_map(&self, adt: AdtId) -> bool {
        self.program.lang.map == Some(adt)
    }

    fn hook(&mut self, hook: Option<FnId>, args: Vec<Value>, at: At) -> Res {
        match hook {
            Some(f) => self.call(f, args, &[], at.is_std, at.span),
            None => Err(self.error(at, "internal error: the standard library has no `Map`")),
        }
    }

    fn equal(&mut self, a: &Value, b: &Value, at: At) -> Res<bool> {
        Ok(match (a, b) {
            (Value::Unit, Value::Unit) => true,
            (Value::Int(a), Value::Int(b)) => a == b,
            (Value::Float(a), Value::Float(b)) => a == b,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Str(a), Value::Str(b)) => a == b,
            (Value::Tag(_, a), Value::Tag(_, b)) => a == b,
            (Value::Tag(..), Value::Enum(_)) | (Value::Enum(_), Value::Tag(..)) => false,
            (Value::Enum(a), Value::Enum(b)) => {
                if a.variant != b.variant {
                    return Ok(false);
                }
                self.check_stack(at)?;
                for (x, y) in a.fields.iter().zip(&b.fields) {
                    if !self.equal(x, y, at)? {
                        return Ok(false);
                    }
                }
                true
            }
            (Value::Tuple(a), Value::Tuple(b)) => {
                self.check_stack(at)?;
                for (x, y) in a.0.iter().zip(&b.0) {
                    if !self.equal(x, y, at)? {
                        return Ok(false);
                    }
                }
                true
            }
            (Value::List(a), Value::List(b)) => {
                if Rc::ptr_eq(a, b) {
                    // Still element by element: a list that holds NaN is
                    // not equal to itself.
                }
                self.check_stack(at)?;
                let len = a.0.borrow().len();
                if len != b.0.borrow().len() {
                    return Ok(false);
                }
                for i in 0..len {
                    // No borrow is held while elements are compared: that
                    // may run code of the program (the `Map` hooks).
                    let (x, y) = (a.0.borrow().get(i).cloned(), b.0.borrow().get(i).cloned());
                    match (x, y) {
                        (Some(x), Some(y)) => {
                            if !self.equal(&x, &y, at)? {
                                return Ok(false);
                            }
                        }
                        _ => return Ok(false),
                    }
                }
                true
            }
            (Value::Struct(a), Value::Struct(b)) => {
                self.check_stack(at)?;
                if self.is_map(a.adt) {
                    let hook = self.program.lang.map_eq;
                    return Ok(self
                        .hook(
                            hook,
                            vec![Value::Struct(a.clone()), Value::Struct(b.clone())],
                            at,
                        )?
                        .bool());
                }
                let count = a.fields.borrow().len();
                for i in 0..count {
                    let (x, y) = (a.fields.borrow()[i].clone(), b.fields.borrow()[i].clone());
                    if !self.equal(&x, &y, at)? {
                        return Ok(false);
                    }
                }
                true
            }
            (Value::Fn(a), Value::Fn(b)) => Rc::ptr_eq(a, b),
            _ => unreachable!("the checker promised two values of one type"),
        })
    }

    /// The order of two values inside a structure, where NaN counts as
    /// equal to everything.
    fn compare(&mut self, a: &Value, b: &Value, at: At) -> Res<Ordering> {
        Ok(match (a, b) {
            (Value::Unit, Value::Unit) => Ordering::Equal,
            (Value::Int(a), Value::Int(b)) => a.cmp(b),
            (Value::Float(a), Value::Float(b)) => a.partial_cmp(b).unwrap_or(Ordering::Equal),
            (Value::Bool(a), Value::Bool(b)) => a.cmp(b),
            (Value::Str(a), Value::Str(b)) => a.cmp(b),
            (Value::Tag(_, a), Value::Tag(_, b)) => a.cmp(b),
            (Value::Tag(_, a), Value::Enum(b)) => a.cmp(&b.variant),
            (Value::Enum(a), Value::Tag(_, b)) => a.variant.cmp(b),
            (Value::Enum(a), Value::Enum(b)) => {
                if a.variant != b.variant {
                    return Ok(a.variant.cmp(&b.variant));
                }
                self.check_stack(at)?;
                for (x, y) in a.fields.iter().zip(&b.fields) {
                    let order = self.compare(x, y, at)?;
                    if order != Ordering::Equal {
                        return Ok(order);
                    }
                }
                Ordering::Equal
            }
            (Value::Tuple(a), Value::Tuple(b)) => {
                self.check_stack(at)?;
                for (x, y) in a.0.iter().zip(&b.0) {
                    let order = self.compare(x, y, at)?;
                    if order != Ordering::Equal {
                        return Ok(order);
                    }
                }
                Ordering::Equal
            }
            (Value::List(a), Value::List(b)) => {
                self.check_stack(at)?;
                let mut i = 0;
                loop {
                    let (x, y) = (a.0.borrow().get(i).cloned(), b.0.borrow().get(i).cloned());
                    match (x, y) {
                        (Some(x), Some(y)) => {
                            let order = self.compare(&x, &y, at)?;
                            if order != Ordering::Equal {
                                return Ok(order);
                            }
                        }
                        (None, None) => return Ok(Ordering::Equal),
                        (None, Some(_)) => return Ok(Ordering::Less),
                        (Some(_), None) => return Ok(Ordering::Greater),
                    }
                    i += 1;
                }
            }
            (Value::Struct(a), Value::Struct(b)) => {
                if self.is_map(a.adt) {
                    return Err(self.error(at, "maps cannot be ordered"));
                }
                self.check_stack(at)?;
                let count = a.fields.borrow().len();
                for i in 0..count {
                    let (x, y) = (a.fields.borrow()[i].clone(), b.fields.borrow()[i].clone());
                    let order = self.compare(&x, &y, at)?;
                    if order != Ordering::Equal {
                        return Ok(order);
                    }
                }
                Ordering::Equal
            }
            (Value::Fn(_), Value::Fn(_)) => {
                return Err(self.error(at, "functions cannot be ordered"));
            }
            _ => unreachable!("the checker promised two values of one type"),
        })
    }

    /// A hash that agrees with `equal`.
    fn hash(&mut self, value: &Value, at: At) -> Res<u64> {
        const SEED: u64 = 0xcbf2_9ce4_8422_2325;
        fn mix(h: u64, x: u64) -> u64 {
            (h ^ x).wrapping_mul(0x0000_0100_0000_01b3).rotate_left(23)
                ^ x.wrapping_mul(0x9E37_79B9_7F4A_7C15)
        }
        Ok(match value {
            Value::Unit => SEED,
            Value::Int(v) => mix(SEED, *v as u64),
            // 0.0 and -0.0 are equal and must hash alike.
            Value::Float(v) => mix(SEED, if *v == 0.0 { 0 } else { v.to_bits() }),
            Value::Bool(v) => mix(SEED, u64::from(*v)),
            Value::Str(s) => {
                let mut h = SEED;
                for &b in s.iter() {
                    h = (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
                }
                mix(h, s.len() as u64)
            }
            Value::Tag(_, variant) => mix(SEED, u64::from(*variant) + 1),
            Value::Enum(e) => {
                self.check_stack(at)?;
                let mut h = mix(SEED, u64::from(e.variant) + 1);
                for f in &e.fields {
                    h = mix(h, self.hash(f, at)?);
                }
                h
            }
            Value::Tuple(t) => {
                self.check_stack(at)?;
                let mut h = SEED;
                for f in &t.0 {
                    h = mix(h, self.hash(f, at)?);
                }
                h
            }
            Value::List(list) => {
                self.check_stack(at)?;
                let mut h = SEED;
                let mut i = 0;
                loop {
                    let Some(item) = list.0.borrow().get(i).cloned() else {
                        break;
                    };
                    h = mix(h, self.hash(&item, at)?);
                    i += 1;
                }
                mix(h, i as u64)
            }
            Value::Struct(s) => {
                self.check_stack(at)?;
                if self.is_map(s.adt) {
                    let hook = self.program.lang.map_hash;
                    return Ok(self.hook(hook, vec![value.clone()], at)?.int() as u64);
                }
                let count = s.fields.borrow().len();
                let mut h = SEED;
                for i in 0..count {
                    let field = s.fields.borrow()[i].clone();
                    h = mix(h, self.hash(&field, at)?);
                }
                h
            }
            Value::Fn(f) => mix(SEED, Rc::as_ptr(f) as usize as u64),
        })
    }

    fn write_text(&mut self, value: &Value, quoted: bool, out: &mut Vec<u8>, at: At) -> Res<()> {
        match value {
            Value::Unit => out.put(b"()"),
            Value::Int(v) => text::int(*v, out),
            Value::Float(v) => text::float(*v, out),
            Value::Bool(v) => out.put(if *v { b"true" } else { b"false" }),
            Value::Str(s) if quoted => text::quoted(s, out),
            Value::Str(s) => out.put(s),
            Value::Tag(adt, variant) => {
                out.put(
                    self.program.adts[adt.0 as usize].variants()[*variant as usize]
                        .name
                        .as_bytes(),
                );
            }
            Value::Enum(e) => {
                self.check_stack(at)?;
                out.put(
                    self.program.adts[e.adt.0 as usize].variants()[e.variant as usize]
                        .name
                        .as_bytes(),
                );
                out.put(b"(");
                for (i, f) in e.fields.iter().enumerate() {
                    if i > 0 {
                        out.put(b", ");
                    }
                    self.write_text(f, true, out, at)?;
                }
                out.put(b")");
            }
            Value::Tuple(t) => {
                self.check_stack(at)?;
                out.put(b"(");
                for (i, f) in t.0.iter().enumerate() {
                    if i > 0 {
                        out.put(b", ");
                    }
                    self.write_text(f, true, out, at)?;
                }
                out.put(b")");
            }
            Value::List(list) => {
                self.check_stack(at)?;
                out.put(b"[");
                let mut i = 0;
                loop {
                    let Some(item) = list.0.borrow().get(i).cloned() else {
                        break;
                    };
                    if i > 0 {
                        out.put(b", ");
                    }
                    self.write_text(&item, true, out, at)?;
                    i += 1;
                }
                out.put(b"]");
            }
            Value::Struct(s) => {
                self.check_stack(at)?;
                if self.is_map(s.adt) {
                    let hook = self.program.lang.map_text;
                    let text = self.hook(hook, vec![value.clone()], at)?;
                    out.put(text.text());
                    return Ok(());
                }
                let program = self.program;
                let adt = &program.adts[s.adt.0 as usize];
                out.put(adt.name.as_bytes());
                out.put(b"(");
                for (i, field) in adt.fields().iter().enumerate() {
                    if i > 0 {
                        out.put(b", ");
                    }
                    out.put(field.name.as_bytes());
                    out.put(b": ");
                    let v = s.fields.borrow()[i].clone();
                    self.write_text(&v, true, out, at)?;
                }
                out.put(b")");
            }
            Value::Fn(_) => out.put(b"<fn>"),
        }
        Ok(())
    }

    /// Identity (SPEC 10.1). What cannot change has none: strings are
    /// compared by their bytes, tuples and enum values part by part.
    fn same(&mut self, a: &Value, b: &Value, at: At) -> Res<bool> {
        Ok(match (a, b) {
            (Value::Unit, Value::Unit) => true,
            (Value::Int(a), Value::Int(b)) => a == b,
            (Value::Float(a), Value::Float(b)) => a.to_bits() == b.to_bits(),
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Str(a), Value::Str(b)) => a == b,
            (Value::Tag(_, a), Value::Tag(_, b)) => a == b,
            (Value::Enum(a), Value::Enum(b)) => {
                if a.variant != b.variant {
                    return Ok(false);
                }
                self.check_stack(at)?;
                for (x, y) in a.fields.iter().zip(&b.fields) {
                    if !self.same(x, y, at)? {
                        return Ok(false);
                    }
                }
                true
            }
            (Value::Tuple(a), Value::Tuple(b)) => {
                self.check_stack(at)?;
                for (x, y) in a.0.iter().zip(&b.0) {
                    if !self.same(x, y, at)? {
                        return Ok(false);
                    }
                }
                true
            }
            (Value::List(a), Value::List(b)) => Rc::ptr_eq(a, b),
            (Value::Struct(a), Value::Struct(b)) => Rc::ptr_eq(a, b),
            (Value::Fn(a), Value::Fn(b)) => Rc::ptr_eq(a, b),
            _ => false,
        })
    }

    // ---- Intrinsics ----

    fn fail_os(&mut self, e: &std::io::Error) {
        self.errno = os_number(e);
    }

    fn intrinsic(&mut self, which: Intrinsic, args: Vec<Value>) -> Res {
        use std::os::unix::ffi::{OsStrExt, OsStringExt};
        // Everything here is library code: errors are reported at the call
        // that entered the library.
        let at = At {
            is_std: true,
            span: self.entry,
        };
        let path = |v: &Value| std::path::PathBuf::from(std::ffi::OsStr::from_bytes(v.text()));
        let float1 = |f: fn(f64) -> f64| Value::Float(f(args[0].float()));
        Ok(match which {
            Intrinsic::Panic => {
                let message = String::from_utf8_lossy(args[0].text()).into_owned();
                return Err(self.error(at, message));
            }
            Intrinsic::Str | Intrinsic::Repr => {
                // A string is its own text: no copy.
                if which == Intrinsic::Str && matches!(args[0], Value::Str(_)) {
                    return Ok(args[0].clone());
                }
                let mut out = Vec::new();
                self.write_text(&args[0], which == Intrinsic::Repr, &mut out, at)?;
                Value::bytes(out)
            }
            Intrinsic::Same => Value::Bool(self.same(&args[0], &args[1], at)?),
            Intrinsic::Hash => Value::Int(self.hash(&args[0], at)? as i64),
            Intrinsic::Caller => Value::str(&self.position(self.entry)),

            Intrinsic::IntToFloat => Value::Float(args[0].int() as f64),
            Intrinsic::WrapAdd => Value::Int(args[0].int().wrapping_add(args[1].int())),
            Intrinsic::WrapSub => Value::Int(args[0].int().wrapping_sub(args[1].int())),
            Intrinsic::WrapMul => Value::Int(args[0].int().wrapping_mul(args[1].int())),

            Intrinsic::FloatAbs => float1(libm::fabs),
            Intrinsic::FloatFloor => float1(libm::floor),
            Intrinsic::FloatCeil => float1(libm::ceil),
            Intrinsic::FloatRound => float1(libm::round),
            Intrinsic::FloatTrunc => float1(libm::trunc),
            Intrinsic::FloatSqrt => float1(libm::sqrt),
            Intrinsic::FloatExp => float1(libm::exp),
            Intrinsic::FloatLn => float1(libm::log),
            Intrinsic::FloatSin => float1(libm::sin),
            Intrinsic::FloatCos => float1(libm::cos),
            Intrinsic::FloatPow => Value::Float(libm::pow(args[0].float(), args[1].float())),
            // The caller has checked the range.
            Intrinsic::FloatToIntRaw => Value::Int(args[0].float() as i64),
            Intrinsic::FloatFixedRaw => {
                let mut out = Vec::new();
                text::fixed(
                    args[0].float(),
                    args[1].int().clamp(0, 30) as usize,
                    &mut out,
                );
                Value::bytes(out)
            }

            Intrinsic::StrLen => Value::Int(args[0].text().len() as i64),
            Intrinsic::StrSub => {
                let s = args[0].text();
                let end = (args[2].int().max(0) as usize).min(s.len());
                let start = (args[1].int().max(0) as usize).min(end);
                Value::Str(Rc::from(&s[start..end]))
            }
            Intrinsic::StrPack => {
                let list = args[0].items().0.borrow();
                Value::bytes(list.iter().map(|v| v.int() as u8).collect())
            }
            Intrinsic::StrConcatAll => {
                let list = args[0].items().0.borrow();
                let mut out = Vec::with_capacity(list.iter().map(|v| v.text().len()).sum());
                for part in list.iter() {
                    out.extend_from_slice(part.text());
                }
                Value::bytes(out)
            }
            Intrinsic::StrParseFloatRaw => Value::Float(text::parse_float(args[0].text())),
            Intrinsic::StrFind => {
                let (s, part) = (args[0].text(), args[1].text());
                let start = args[2].int().max(0) as usize;
                let found = if start > s.len() {
                    None
                } else if part.is_empty() {
                    Some(start)
                } else {
                    s[start..]
                        .windows(part.len())
                        .position(|w| w == &part[..])
                        .map(|i| i + start)
                };
                Value::Int(found.map_or(-1, |i| i as i64))
            }

            Intrinsic::ListLen => Value::Int(args[0].items().0.borrow().len() as i64),
            Intrinsic::ListPush => {
                let mut args = args;
                let item = args.pop().unwrap_or(Value::Unit);
                args[0].items().0.borrow_mut().push(item);
                Value::Unit
            }
            Intrinsic::ListTakeLast => {
                let last = args[0].items().0.borrow_mut().pop();
                match last {
                    Some(v) => v,
                    None => {
                        return Err(self.error(at, "internal error: `take_last` on an empty list"));
                    }
                }
            }
            Intrinsic::ListCopies => {
                let mut args = args;
                let item = args.pop().unwrap_or(Value::Unit);
                let count = args[0].int().max(0) as usize;
                let mut items = Vec::new();
                if items.try_reserve_exact(count).is_err() {
                    return Err(self.error(at, "out of memory"));
                }
                items.resize(count, item);
                Value::list(items)
            }
            Intrinsic::ListTruncate => {
                let len = args[1].int().max(0) as usize;
                // The removed elements are dropped after the borrow ends.
                let removed: Vec<Value> = {
                    let mut list = args[0].items().0.borrow_mut();
                    let keep = len.min(list.len());
                    list.drain(keep..).collect()
                };
                drop(removed);
                Value::Unit
            }

            Intrinsic::SysWrite => {
                let text = args[1].text();
                match args[0].int() {
                    1 => {
                        self.out.extend_from_slice(text);
                        if self.out.len() >= OUT_BUFFER {
                            self.flush();
                        }
                    }
                    2 => {
                        let _ = std::io::stderr().lock().write_all(text);
                    }
                    _ => {}
                }
                Value::Unit
            }
            Intrinsic::SysFlush => {
                self.flush();
                Value::Unit
            }
            Intrinsic::SysRead => {
                self.errno = 0;
                // Output written so far should be seen before the program
                // waits for input.
                self.flush();
                let mut buf = Vec::new();
                let read = if self.line_input {
                    std::io::BufRead::read_until(&mut std::io::stdin().lock(), b'\n', &mut buf)
                } else {
                    buf.resize(1 << 16, 0);
                    std::io::stdin().lock().read(&mut buf)
                };
                match read {
                    Ok(n) => {
                        buf.truncate(n);
                        Value::bytes(buf)
                    }
                    Err(e) => {
                        self.fail_os(&e);
                        Value::str("")
                    }
                }
            }
            Intrinsic::SysErrno => Value::Int(self.errno),

            // The file operations take the jail of the file system and a
            // path. Without a jail the path means what it means to the
            // system. With one it is looked up beneath the directories of
            // the jail by the code that native programs use (`beneath.rs`).
            Intrinsic::FsRead => {
                self.errno = 0;
                let result =
                    match Beneath::open(&args[0], &args[1]) {
                        Ok(None) => std::fs::read(path(&args[1])).map_err(|e| os_number(&e)),
                        Ok(Some(place)) => place
                            .file(beneath::O_RDONLY | beneath::O_CLOEXEC)
                            .and_then(|mut f| {
                                let mut data = Vec::new();
                                match f.read_to_end(&mut data) {
                                    Ok(_) => Ok(data),
                                    Err(e) => Err(os_number(&e)),
                                }
                            }),
                        Err(e) => Err(e),
                    };
                match result {
                    Ok(data) => Value::bytes(data),
                    Err(e) => {
                        self.errno = e;
                        Value::str("")
                    }
                }
            }
            Intrinsic::FsWrite => {
                self.errno = 0;
                let append = args[3].bool();
                let file = match Beneath::open(&args[0], &args[1]) {
                    Ok(None) => {
                        let mut options = std::fs::OpenOptions::new();
                        options.write(true).create(true);
                        if append {
                            options.append(true);
                        } else {
                            options.truncate(true);
                        }
                        options.open(path(&args[1])).map_err(|e| os_number(&e))
                    }
                    Ok(Some(place)) => place.file(
                        beneath::O_WRONLY
                            | beneath::O_CREAT
                            | beneath::O_CLOEXEC
                            | if append {
                                beneath::O_APPEND
                            } else {
                                beneath::O_TRUNC
                            },
                    ),
                    Err(e) => Err(e),
                };
                let result =
                    file.and_then(|mut f| f.write_all(args[2].text()).map_err(|e| os_number(&e)));
                if let Err(e) = result {
                    self.errno = e;
                }
                Value::Unit
            }
            // Asking is not an operation that can fail.
            Intrinsic::FsKind => Value::Int(match Beneath::open(&args[0], &args[1]) {
                Ok(None) => match std::fs::metadata(path(&args[1])) {
                    Err(_) => 0,
                    Ok(m) if m.is_dir() => 2,
                    Ok(_) => 1,
                },
                // SAFETY: the path ends in a zero byte.
                Ok(Some(place)) => unsafe { beneath::kind(place.dir, place.path.as_ptr()) },
                Err(_) => 0,
            }),
            Intrinsic::FsList => {
                self.errno = 0;
                let mut names = Vec::new();
                match Beneath::open(&args[0], &args[1]) {
                    Ok(None) => match std::fs::read_dir(path(&args[1])) {
                        Ok(entries) => {
                            for entry in entries {
                                match entry {
                                    Ok(e) => names.push(Value::bytes(e.file_name().into_vec())),
                                    Err(e) => self.fail_os(&e),
                                }
                            }
                        }
                        Err(e) => self.fail_os(&e),
                    },
                    Ok(Some(place)) => {
                        let flags = beneath::O_RDONLY | beneath::O_DIRECTORY | beneath::O_CLOEXEC;
                        match place.file(flags) {
                            Ok(dir) => {
                                use std::os::fd::AsRawFd;
                                let mut each =
                                    |name: &[u8]| names.push(Value::bytes(name.to_vec()));
                                // SAFETY: the descriptor is open.
                                let r = unsafe { beneath::names(dir.as_raw_fd(), &mut each) };
                                if r < 0 {
                                    self.errno = -r as i64;
                                }
                            }
                            Err(e) => self.errno = e,
                        }
                    }
                    Err(e) => self.errno = e,
                }
                Value::list(names)
            }
            Intrinsic::FsMkdir => {
                self.errno = 0;
                match Beneath::open(&args[0], &args[1]) {
                    Ok(None) => {
                        if let Err(e) = std::fs::create_dir(path(&args[1])) {
                            self.fail_os(&e);
                        }
                    }
                    Ok(Some(mut place)) => {
                        // SAFETY: the path ends in a zero byte.
                        let r =
                            unsafe { beneath::make_dir(place.dir, place.path.as_mut_ptr(), 0o777) };
                        if r < 0 {
                            self.errno = -r as i64;
                        }
                    }
                    Err(e) => self.errno = e,
                }
                Value::Unit
            }
            Intrinsic::FsRemove => {
                self.errno = 0;
                match Beneath::open(&args[0], &args[1]) {
                    Ok(None) => {
                        let p = path(&args[1]);
                        let result = match std::fs::symlink_metadata(&p) {
                            Ok(m) if m.is_dir() => std::fs::remove_dir(&p),
                            Ok(_) => std::fs::remove_file(&p),
                            Err(e) => Err(e),
                        };
                        if let Err(e) = result {
                            self.fail_os(&e);
                        }
                    }
                    Ok(Some(mut place)) => {
                        // SAFETY: the path ends in a zero byte.
                        let r = unsafe { beneath::remove(place.dir, place.path.as_mut_ptr()) };
                        if r < 0 {
                            self.errno = -r as i64;
                        }
                    }
                    Err(e) => self.errno = e,
                }
                Value::Unit
            }

            Intrinsic::ProcRun => {
                self.errno = 0;
                let program = std::ffi::OsStr::from_bytes(args[0].text()).to_os_string();
                let list: Vec<std::ffi::OsString> = args[1]
                    .items()
                    .0
                    .borrow()
                    .iter()
                    .map(|v| std::ffi::OsStr::from_bytes(v.text()).to_os_string())
                    .collect();
                match std::process::Command::new(program).args(list).output() {
                    Ok(output) => {
                        use std::os::unix::process::ExitStatusExt;
                        self.proc_out = Rc::from(output.stdout);
                        self.proc_err = Rc::from(output.stderr);
                        // A program ended by a signal reports 128 + signal,
                        // as shells do.
                        let code = output
                            .status
                            .code()
                            .or_else(|| output.status.signal().map(|s| 128 + s));
                        Value::Int(i64::from(code.unwrap_or(-1)))
                    }
                    Err(e) => {
                        self.fail_os(&e);
                        self.proc_out = Rc::from(&b""[..]);
                        self.proc_err = Rc::from(&b""[..]);
                        Value::Int(-1)
                    }
                }
            }
            Intrinsic::ProcOut => Value::Str(self.proc_out.clone()),
            Intrinsic::ProcErr => Value::Str(self.proc_err.clone()),

            Intrinsic::ClockNow => {
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
                Value::Int(now.map_or(0, |d| d.as_millis() as i64))
            }
            Intrinsic::ClockSleep => {
                std::thread::sleep(std::time::Duration::from_millis(args[0].int().max(0) as u64));
                Value::Unit
            }
            Intrinsic::EnvGet => {
                self.errno = 0;
                match std::env::var_os(std::ffi::OsStr::from_bytes(args[0].text())) {
                    Some(v) => Value::bytes(v.into_vec()),
                    None => {
                        // 2 is ENOENT: there is no such variable.
                        self.errno = 2;
                        Value::str("")
                    }
                }
            }
            Intrinsic::ArgCount => Value::Int(self.args.len() as i64),
            Intrinsic::ArgAt => {
                let i = args[0].int();
                match usize::try_from(i).ok().and_then(|i| self.args.get(i)) {
                    Some(a) => Value::bytes(a.clone()),
                    None => Value::str(""),
                }
            }
        })
    }
}

/// Matches `value` against `pat`, storing what the pattern binds. Patterns
/// run no code of the program, so this needs no interpreter.
fn bind(fr: &mut Frame, pat: &Pat, value: &Value) -> bool {
    match (pat, value) {
        (Pat::Wild, _) => true,
        (Pat::Bind(id), _) => {
            fr.locals[id.0 as usize] = value.clone();
            true
        }
        (Pat::Int(a), Value::Int(b)) => a == b,
        (Pat::Bool(a), Value::Bool(b)) => a == b,
        (Pat::Str(a), Value::Str(b)) => a == b,
        (Pat::Variant { variant, args, .. }, Value::Tag(_, v)) => variant == v && args.is_empty(),
        (Pat::Variant { variant, args, .. }, Value::Enum(e)) => {
            *variant == e.variant && args.iter().zip(&e.fields).all(|(p, v)| bind(fr, p, v))
        }
        (Pat::Tuple(pats), Value::Tuple(t)) => pats.iter().zip(&t.0).all(|(p, v)| bind(fr, p, v)),
        (Pat::Or(alts), _) => alts.iter().any(|p| bind(fr, p, value)),
        _ => false,
    }
}
