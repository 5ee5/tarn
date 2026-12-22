//! The interactive session behind `tarn repl`.
//!
//! There is no second implementation of the language here. Every input is
//! turned into ordinary source text and goes through the same checker and
//! interpreter as a program:
//!
//! - Declarations (`fn`, `struct`, `enum`, `use`) are appended to one
//!   growing source text, the session's module.
//! - Statements become the body of a function that takes the session's
//!   variables as parameters. After it has run, the variables are read back
//!   out of its locals.
//!
//! The module is checked again from the start at every step, which keeps the
//! session honest (a new declaration that breaks an old one is refused) and
//! costs a few milliseconds. What must survive from step to step are the
//! values: a closure made three steps ago still names its function by number.
//! So the session keeps one cumulative program whose numbers never change:
//! the functions and types of each freshly checked module are renumbered
//! into it, found again by where they are in the source. To keep those
//! places fixed, the source only grows; a redefined declaration is blanked
//! out, not removed.

use std::collections::{HashMap, HashSet};

use crate::ast::{self, ItemKind, PatKind, StmtKind};
use crate::check;
use crate::hir::{Expr, ExprKind, FnId, Pat, Program, Stmt};
use crate::interp::{Interp, State, Value};
use crate::lexer::{self, Token, TokenKind};
use crate::parser;
use crate::source::{FileId, SourceMap};
use crate::types::{AdtId, Ty};

const PATH: &str = "<repl>";
const STEP: &str = "__repl";

/// Where a function or type is declared: file, start, end, and its name.
type Key = (String, u32, u32, String);

/// One declaration in the session's source.
#[derive(Clone)]
struct Chunk {
    lo: usize,
    hi: usize,
    /// What it declares: `name`, `Type`, `Type.method`, or `use a.b`.
    name: String,
}

#[derive(Clone)]
struct Binding {
    name: String,
    /// The type as source text, for the parameter list of the next step.
    ty: String,
    mutable: bool,
    value: Value,
}

/// What a step has to say. The program's own output has already been
/// written when this is returned.
#[derive(Default, Debug, PartialEq)]
pub struct Reply {
    /// For standard output: the value of an expression, or an answer to a
    /// command.
    pub out: String,
    /// For standard error: diagnostics or a runtime error.
    pub err: String,
    pub quit: bool,
}

pub struct Repl {
    map: SourceMap,
    source: String,
    chunks: Vec<Chunk>,
    bindings: Vec<Binding>,
    program: Program,
    fn_ids: HashMap<Key, FnId>,
    adt_ids: HashMap<Key, AdtId>,
    state: Option<State>,
    args: Vec<String>,
    color: bool,
    /// Check statements but do not run them. For tests that feed the
    /// session text which may loop forever.
    pub dry_run: bool,
}

/// An input, split into its declarations and its statements.
struct Split {
    /// The input with everything but the declarations blanked out.
    items: String,
    /// The input with the declarations blanked out.
    stmts: String,
    /// The declarations: byte range in the input, name, and whether it is
    /// a type.
    declared: Vec<(usize, usize, String, bool)>,
    has_stmts: bool,
}

/// What the statements of a step look like, from a first parse.
#[derive(Default)]
struct Shape {
    /// Names bound by `let` and `var` at the top level, with mutability.
    names: Vec<(String, bool)>,
    /// Where the last statement starts, if it is an expression.
    last_expr: Option<usize>,
}

const HELP: &str = "\
Type a statement, an expression or a declaration.
  let x = 1 + 2          a variable, kept for the following lines
  x * 2                  an expression: its value is printed
  fn twice(n: Int) -> Int => n * 2
  w.out.print(\"hi\")      `w` is the session's World
An input goes on to the next line while a bracket is open or the line ends
in an operator. An empty line ends it.
  :type EXPR             the type of an expression, without running it
  :vars                  the variables of the session
  :reset                 forget everything
  :quit                  leave (also end of input)
";

impl Repl {
    pub fn new(args: Vec<String>, color: bool) -> Repl {
        let mut repl = Repl {
            map: SourceMap::new(),
            source: String::new(),
            chunks: Vec::new(),
            bindings: Vec::new(),
            program: Program::default(),
            fn_ids: HashMap::new(),
            adt_ids: HashMap::new(),
            state: None,
            args,
            color,
            dry_run: false,
        };
        repl.start();
        repl
    }

    /// Checks the empty module, which brings in the standard library, and
    /// makes the session's `w`.
    fn start(&mut self) {
        let text = format!("fn {STEP}() {{\n}}\n");
        let checked = self.check(&text);
        let real_world = checked.program.lang.real_world;
        let fns = self.merge(checked.program, checked.root_file, 0);
        let Some(real_world) = real_world else { return };
        let world = fns[real_world.0 as usize];
        let mut machine = Interp::with_state(
            &self.program,
            &self.map,
            self.args.clone(),
            State::default(),
        );
        if let Ok(value) = machine.run_fn(world, Vec::new()) {
            self.bindings.push(Binding {
                name: "w".to_string(),
                ty: "World".to_string(),
                mutable: false,
                value,
            });
        }
        self.state = Some(machine.into_state());
    }

    /// True if `input` is not finished: a bracket or a raw string is still
    /// open, or it ends in a token that cannot end a statement.
    pub fn wants_more(input: &str) -> bool {
        let lexed = lexer::lex(FileId(0), input);
        let mut depth = 0i32;
        let mut last = None;
        for t in &lexed.tokens {
            match t.kind {
                TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace => depth += 1,
                TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace => depth -= 1,
                TokenKind::Newline | TokenKind::Eof => continue,
                _ => {}
            }
            last = Some(&t.kind);
        }
        depth > 0 || lexed.unclosed_raw || last.is_some_and(lexer::continues_after)
    }

    /// Runs one input: a command, or declarations and statements.
    pub fn eval(&mut self, input: &str) -> Reply {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Reply::default();
        }
        if let Some(command) = trimmed.strip_prefix(':') {
            return self.command(command);
        }
        self.step(input, false)
    }

    fn command(&mut self, command: &str) -> Reply {
        let (name, rest) = match command.split_once(char::is_whitespace) {
            Some((name, rest)) => (name, rest.trim()),
            None => (command, ""),
        };
        let mut reply = Reply::default();
        match name {
            "q" | "quit" | "exit" => reply.quit = true,
            "h" | "help" | "?" => reply.out = HELP.to_string(),
            "reset" => {
                *self = Repl::new(std::mem::take(&mut self.args), self.color);
            }
            "vars" => {
                for b in &self.bindings {
                    let word = if b.mutable { "var" } else { "let" };
                    reply.out += &format!("{word} {}: {}\n", b.name, b.ty);
                }
            }
            "t" | "type" if !rest.is_empty() => reply = self.step(rest, true),
            "t" | "type" => reply.err = "usage: :type EXPRESSION\n".to_string(),
            _ => reply.err = format!("unknown command `:{name}`; try :help\n"),
        }
        reply
    }

    fn check(&mut self, text: &str) -> check::Checked {
        let load = |rel: &str| {
            let text = std::fs::read_to_string(rel).ok()?;
            Some((rel.to_string(), text))
        };
        check::check(&mut self.map, PATH, text, &load)
    }

    fn step(&mut self, input: &str, type_only: bool) -> Reply {
        let mut reply = Reply::default();
        let split = split(input);
        if type_only && !split.declared.is_empty() {
            reply.err = ":type takes an expression, not a declaration\n".to_string();
            return reply;
        }
        let saved = (self.source.clone(), self.chunks.clone());

        // A declaration of a name that exists replaces the old one, whose
        // text is blanked so that everything else keeps its place.
        let mut retyped = Vec::new();
        let mut new_items = split.items.clone();
        for (lo, hi, name, is_type) in &split.declared {
            if name.starts_with("use ") && self.chunks.iter().any(|c| c.name == *name) {
                blank(&mut new_items, *lo, *hi);
                continue;
            }
            for old in self.chunks.iter().filter(|c| c.name == *name) {
                blank(&mut self.source, old.lo, old.hi);
            }
            self.chunks.retain(|c| c.name != *name);
            if *is_type {
                retyped.push(name.clone());
            }
        }
        if !split.declared.is_empty() {
            let base = self.source.len();
            for (lo, hi, name, _) in &split.declared {
                self.chunks.push(Chunk {
                    lo: base + lo,
                    hi: base + hi,
                    name: name.clone(),
                });
            }
            self.source += &new_items;
            self.source += "\n";
        }
        // A variable whose type is being replaced cannot be passed on.
        let (kept, lost): (Vec<Binding>, Vec<Binding>) = self
            .bindings
            .iter()
            .cloned()
            .partition(|b| !retyped.iter().any(|t| mentions(&b.ty, t)));

        // The step function: the variables come in as parameters and are
        // read back out of the `__o` locals.
        let mut head = format!("fn {STEP}(");
        for (i, b) in kept.iter().enumerate() {
            head += &format!("{}__b{i}: {}", if i > 0 { ", " } else { "" }, b.ty);
        }
        head += ") {\n";
        for (i, b) in kept.iter().enumerate() {
            head += &format!(
                "{} {} = __b{i}\n",
                if b.mutable { "var" } else { "let" },
                b.name
            );
        }
        let shape = if split.has_stmts {
            shape_of(
                &format!("{head}{}\n}}\n", split.stmts),
                kept.len(),
                head.len(),
            )
        } else {
            Shape::default()
        };
        let mut names: Vec<(String, bool)> =
            kept.iter().map(|b| (b.name.clone(), b.mutable)).collect();
        for (name, mutable) in &shape.names {
            match names.iter_mut().find(|(n, _)| n == name) {
                Some(slot) => slot.1 = *mutable,
                None => names.push((name.clone(), *mutable)),
            }
        }
        let mut tail = String::new();
        for (i, (name, _)) in names.iter().enumerate() {
            tail += &format!("let __o{i} = {name}\n");
        }
        tail += "let __done = true\n}\n";
        let step_start = self.source.len();

        // The value of a final expression is caught in `__it`. If that
        // binding itself is what does not check (the type of a lone `None`
        // cannot be told), the statement is taken as it was typed, so that
        // the message is about the user's text.
        let mut last_expr = shape.last_expr;
        let checked = loop {
            let mut body = split.stmts.clone();
            if let Some(at) = last_expr {
                // A newline after `=` does not end the statement, and it
                // keeps the columns of the expression as they were typed.
                body.insert_str(at, "let __it =\n");
            }
            let text = format!("{}{head}{body}\n{tail}", self.source);
            let checked = self.check(&text);
            let errors: Vec<_> = checked.diags.iter().filter(|d| d.is_error()).collect();
            if errors.is_empty() {
                break checked;
            }
            if last_expr.is_some() && errors.iter().any(|d| d.message.contains("__it")) {
                last_expr = None;
                continue;
            }
            for (i, d) in errors.iter().enumerate() {
                if i > 0 {
                    reply.err += "\n";
                }
                reply.err += &d.render(&self.map, self.color);
            }
            (self.source, self.chunks) = saved;
            return reply;
        };

        // What the step function looks like, before the program is merged.
        let root = checked.root_file;
        let step = checked.program.fns.iter().rposition(|f| {
            f.name == STEP && f.span.file == root && f.span.lo as usize >= step_start
        });
        let Some(step) = step else {
            reply.err = "internal error: the step function was lost\n".to_string();
            (self.source, self.chunks) = saved;
            return reply;
        };
        let local = |name: &str| {
            let f = &checked.program.fns[step];
            f.locals
                .iter()
                .rposition(|l| l.name == name)
                .map(|i| (i, f.locals[i].ty.clone()))
        };
        let outs: Vec<Option<(usize, Ty)>> = (0..names.len())
            .map(|i| local(&format!("__o{i}")))
            .collect();
        let it = if last_expr.is_some() {
            local("__it")
        } else {
            None
        };
        let done = local("__done").map(|(i, _)| i);

        if type_only {
            match &it {
                Some((_, ty)) => reply.out = format!("{ty}\n"),
                None => reply.err = ":type takes an expression\n".to_string(),
            }
            (self.source, self.chunks) = saved;
            return reply;
        }

        // From here on the declarations of this input stay, whatever the
        // statements do.
        let fns = self.merge(checked.program, root, step_start);
        self.bindings = kept;
        for b in &lost {
            reply.err += &format!(
                "note: `{}` is forgotten: its type `{}` was declared again\n",
                b.name, b.ty
            );
        }
        if !split.has_stmts || self.dry_run {
            return reply;
        }
        let step = fns[step];
        let args: Vec<Value> = self.bindings.iter().map(|b| b.value.clone()).collect();
        let state = self.state.take().unwrap_or_default();
        let mut machine = Interp::with_state(&self.program, &self.map, self.args.clone(), state);
        let (result, locals) = machine.run_fn_keeping_locals(step, args);
        machine.flush();
        let finished = done.is_some_and(|i| matches!(locals.get(i), Some(Value::Bool(true))));
        match result {
            Err(e) => reply.err = machine.report(&e),
            Ok(_) if !finished => {
                // A `return` at the top level left the step early: nothing
                // it declared exists.
            }
            Ok(_) => {
                let mut bindings = Vec::new();
                for ((name, mutable), out) in names.iter().zip(&outs) {
                    let Some((index, ty)) = out else { continue };
                    bindings.push(Binding {
                        name: name.clone(),
                        ty: ty.to_string(),
                        mutable: *mutable,
                        value: locals[*index].clone(),
                    });
                }
                if let Some((index, ty)) = &it
                    && *ty != Ty::Unit
                {
                    match machine.show(&locals[*index], true) {
                        Ok(text) => reply.out = format!("{text}\n"),
                        Err(e) => reply.err = machine.report(&e),
                    }
                }
                self.state = Some(machine.into_state());
                self.keep(bindings, &mut reply);
                return reply;
            }
        }
        self.state = Some(machine.into_state());
        reply
    }

    /// Takes over the variables of a finished step. One whose type cannot be
    /// written in the session's module (a private type of another module,
    /// say) cannot be a parameter of the next step, and is dropped.
    fn keep(&mut self, bindings: Vec<Binding>, reply: &mut Reply) {
        let fits = |me: &mut Repl, candidates: &[&Binding]| {
            let mut text = format!("{}fn {STEP}(", me.source);
            for (i, b) in candidates.iter().enumerate() {
                text += &format!("{}__b{i}: {}", if i > 0 { ", " } else { "" }, b.ty);
            }
            text += ") {\n}\n";
            // Nothing of this probe is kept, so it gets a map of its own.
            let mut map = SourceMap::new();
            let load = |rel: &str| Some((rel.to_string(), std::fs::read_to_string(rel).ok()?));
            !check::check(&mut map, PATH, &text, &load).has_errors()
        };
        let known: HashSet<(&str, &str)> = self
            .bindings
            .iter()
            .map(|b| (b.name.as_str(), b.ty.as_str()))
            .collect();
        let fresh: Vec<&Binding> = bindings
            .iter()
            .filter(|b| !known.contains(&(b.name.as_str(), b.ty.as_str())))
            .collect();
        let mut dropped = Vec::new();
        if !fresh.is_empty() && !fits(self, &fresh) {
            for b in fresh {
                if !fits(self, &[b]) {
                    dropped.push(b.name.clone());
                    reply.err += &format!(
                        "note: `{}` is not kept: its type `{}` cannot be written here\n",
                        b.name, b.ty
                    );
                }
            }
        }
        self.bindings = bindings
            .into_iter()
            .filter(|b| !dropped.contains(&b.name))
            .collect();
    }

    /// Renumbers a freshly checked program into the session's program and
    /// returns the new number of each of its functions. Functions of the
    /// step (at or after `step_start` in the session's module) are always
    /// new; everything else is found by its place in the source.
    fn merge(&mut self, fresh: Program, root: FileId, step_start: usize) -> Vec<FnId> {
        let mut seen: HashSet<Key> = HashSet::new();
        let mut unique = |map: &SourceMap, file: FileId, lo: u32, hi: u32, name: &str| {
            let mut key = (map.file(file).path.clone(), lo, hi, name.to_string());
            // Two things in one place with one name would be told apart
            // by their order, which does not change either.
            while !seen.insert(key.clone()) {
                key.3.push('\'');
            }
            key
        };
        let mut adts = Vec::with_capacity(fresh.adts.len());
        for adt in fresh.adts {
            let key = unique(
                &self.map,
                adt.span.file,
                adt.span.lo,
                adt.span.hi,
                &adt.name,
            );
            let next = AdtId(self.program.adts.len() as u32);
            let id = *self.adt_ids.entry(key).or_insert(next);
            if id.0 as usize == self.program.adts.len() {
                self.program.adts.push(adt);
            } else {
                self.program.adts[id.0 as usize] = adt;
            }
            adts.push(id);
        }
        let mut fns = Vec::with_capacity(fresh.fns.len());
        let mut next = self.program.fns.len() as u32;
        for f in &fresh.fns {
            let in_step = f.span.file == root && f.span.lo as usize >= step_start;
            let id = if in_step {
                next += 1;
                FnId(next - 1)
            } else {
                let key = unique(&self.map, f.span.file, f.span.lo, f.span.hi, &f.name);
                *self.fn_ids.entry(key).or_insert_with(|| {
                    next += 1;
                    FnId(next - 1)
                })
            };
            fns.push(id);
        }
        for (mut f, id) in fresh.fns.into_iter().zip(&fns) {
            if let Some(body) = &mut f.body {
                renumber(body, &fns, &adts);
            }
            let index = id.0 as usize;
            if index < self.program.fns.len() {
                self.program.fns[index] = f;
            } else {
                // New numbers were handed out in order, so this is the next.
                debug_assert_eq!(index, self.program.fns.len());
                self.program.fns.push(f);
            }
        }
        let f = |id: Option<FnId>| id.map(|id| fns[id.0 as usize]);
        let a = |id: Option<AdtId>| id.map(|id| adts[id.0 as usize]);
        let lang = &fresh.lang;
        self.program.lang = crate::hir::Lang {
            option: a(lang.option),
            result: a(lang.result),
            map: a(lang.map),
            map_eq: f(lang.map_eq),
            map_text: f(lang.map_text),
            map_hash: f(lang.map_hash),
            real_world: f(lang.real_world),
        };
        fns
    }
}

/// Replaces the numbers of functions and types in `body`. The types written
/// in the tree keep their old numbers: the interpreter never reads them.
fn renumber(body: &mut Expr, fns: &[FnId], adts: &[AdtId]) {
    fn pat(p: &mut Pat, adts: &[AdtId]) {
        match p {
            Pat::Variant { adt, args, .. } => {
                *adt = adts[adt.0 as usize];
                args.iter_mut().for_each(|p| pat(p, adts));
            }
            Pat::Tuple(items) | Pat::Or(items) => items.iter_mut().for_each(|p| pat(p, adts)),
            Pat::Wild | Pat::Bind(_) | Pat::Int(_) | Pat::Str(_) | Pat::Bool(_) => {}
        }
    }
    body.walk_mut(&mut |e| match &mut e.kind {
        ExprKind::FnRef { func, .. }
        | ExprKind::Call { func, .. }
        | ExprKind::Lambda { func, .. } => {
            *func = fns[func.0 as usize];
        }
        ExprKind::Struct { adt, .. } | ExprKind::Variant { adt, .. } => *adt = adts[adt.0 as usize],
        ExprKind::Match { arms, .. } => arms.iter_mut().for_each(|arm| pat(&mut arm.pat, adts)),
        ExprKind::ForList { pat: p, .. } => pat(p, adts),
        ExprKind::Block(stmts, _) => {
            for s in stmts {
                if let Stmt::Let { pat: p, .. } = s {
                    pat(p, adts);
                }
            }
        }
        _ => {}
    });
}

/// Overwrites a piece of source with spaces, keeping its line breaks, so
/// that everything after it stays where it is.
fn blank(text: &mut String, lo: usize, hi: usize) {
    let blanked: String = text[lo..hi]
        .chars()
        .map(|c| {
            if c == '\n' {
                "\n".to_string()
            } else {
                " ".repeat(c.len_utf8())
            }
        })
        .collect();
    text.replace_range(lo..hi, &blanked);
}

/// True if the type text `ty` names the type `name`.
fn mentions(ty: &str, name: &str) -> bool {
    ty.split(|c: char| !c.is_alphanumeric() && c != '_')
        .any(|word| word == name)
}

/// Splits an input into declarations and statements. A declaration starts,
/// at the top level, with `struct`, `enum`, `use`, `test`, or `fn` followed
/// by a name (a lambda has `(` there), each possibly after `pub`.
fn split(input: &str) -> Split {
    let lexed = lexer::lex(FileId(0), input);
    let mut result = Split {
        items: input.to_string(),
        stmts: input.to_string(),
        declared: Vec::new(),
        has_stmts: false,
    };
    // Segments: runs of tokens between newlines outside all braces.
    let mut depth = 0i32;
    let mut segment: Vec<&Token> = Vec::new();
    let mut segments: Vec<Vec<&Token>> = Vec::new();
    for t in &lexed.tokens {
        match t.kind {
            TokenKind::LBrace | TokenKind::LParen | TokenKind::LBracket => depth += 1,
            TokenKind::RBrace | TokenKind::RParen | TokenKind::RBracket => depth -= 1,
            TokenKind::Newline | TokenKind::Eof if depth <= 0 => {
                if !segment.is_empty() {
                    segments.push(std::mem::take(&mut segment));
                }
                depth = 0;
                continue;
            }
            _ => {}
        }
        segment.push(t);
    }
    if !segment.is_empty() {
        segments.push(segment);
    }
    for segment in segments {
        let (lo, hi) = (
            segment[0].span.lo as usize,
            segment[segment.len() - 1].span.hi as usize,
        );
        let mut words = segment.iter().map(|t| &t.kind).peekable();
        if words.peek() == Some(&&TokenKind::Pub) {
            words.next();
        }
        let first = words.next();
        let second = words.next();
        let name_of = |kind: Option<&TokenKind>| match kind {
            Some(TokenKind::Lower(name) | TokenKind::Upper(name)) => Some(name.clone()),
            _ => None,
        };
        let declared = match (first, second) {
            (Some(TokenKind::Struct | TokenKind::Enum), name) => name_of(name).map(|n| (n, true)),
            (Some(TokenKind::Use | TokenKind::Test), _) => {
                // Spelled without white space, so the same import twice is
                // recognised.
                let text: String = input[lo..hi]
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ");
                Some((text, false))
            }
            (Some(TokenKind::Fn), Some(TokenKind::Lower(name))) => Some((name.clone(), false)),
            (Some(TokenKind::Fn), Some(TokenKind::Upper(owner))) => {
                // `fn Type.name` or `fn Type[T].name`: the name follows
                // the first `.` outside brackets.
                let mut brackets = 0;
                let mut method = None;
                let mut rest = segment
                    .iter()
                    .map(|t| &t.kind)
                    .skip_while(|k| **k != TokenKind::Fn)
                    .skip(2);
                while let Some(kind) = rest.next() {
                    match kind {
                        TokenKind::LBracket => brackets += 1,
                        TokenKind::RBracket => brackets -= 1,
                        TokenKind::Dot if brackets == 0 => {
                            method = name_of(rest.next());
                            break;
                        }
                        _ => {}
                    }
                }
                Some((format!("{owner}.{}", method.unwrap_or_default()), false))
            }
            _ => None,
        };
        match declared {
            Some((name, is_type)) => {
                blank(&mut result.stmts, lo, hi);
                result.declared.push((lo, hi, name, is_type));
            }
            None => {
                blank(&mut result.items, lo, hi);
                result.has_stmts = true;
            }
        }
    }
    // Comments belong to neither; they may stay in both.
    result
}

/// Parses the step function alone to learn which names its statements
/// declare and whether the last one is an expression. `skip` statements at
/// the start are the session's own; offsets are made relative to `base`.
fn shape_of(text: &str, skip: usize, base: usize) -> Shape {
    fn names(p: &ast::Pattern, mutable: bool, out: &mut Vec<(String, bool)>) {
        match &p.kind {
            PatKind::Bind(name) => {
                out.retain(|(n, _)| n != name);
                out.push((name.clone(), mutable));
            }
            PatKind::Tuple(items) => items.iter().for_each(|p| names(p, mutable, out)),
            PatKind::Variant {
                args: Some(args), ..
            } => args.iter().for_each(|p| names(p, mutable, out)),
            PatKind::Or(alternatives) => {
                if let Some(first) = alternatives.first() {
                    names(first, mutable, out);
                }
            }
            _ => {}
        }
    }
    let mut shape = Shape::default();
    let parsed = parser::parse(FileId(0), text);
    if !parsed.errors.is_empty() {
        return shape;
    }
    let body = parsed
        .module
        .items
        .iter()
        .find_map(|item| match &item.kind {
            ItemKind::Fn(f) if f.name.name == STEP => match &f.body {
                Some(ast::FnBody::Block(block)) => Some(block),
                _ => None,
            },
            _ => None,
        });
    let Some(body) = body else { return shape };
    let stmts = body.stmts.get(skip..).unwrap_or_default();
    for s in stmts {
        match &s.kind {
            StmtKind::Let { pat, .. } => names(pat, false, &mut shape.names),
            StmtKind::Var { name, .. } => {
                shape.names.retain(|(n, _)| *n != name.name);
                shape.names.push((name.name.clone(), true));
            }
            _ => {}
        }
    }
    if let Some(last) = stmts.last()
        && matches!(last.kind, StmtKind::Expr(_))
    {
        shape.last_expr = (last.span.lo as usize).checked_sub(base);
    }
    shape
}
