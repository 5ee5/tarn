//! The formatter: syntax tree back to text in the one standard style.
//!
//! The tree is first turned into a small layout document ([`Doc`]), which is
//! then printed within a line width. Layout depends on the tree and the
//! comments, with two deliberate exceptions, both stable under
//! re-formatting: blank lines between statements are kept (at most one), and
//! a list or map literal written with a line break after `[` stays one
//! element per line.
//!
//! Comments are not in the tree. They are kept in source order and re-attached
//! at statement-level positions: before the element they precede, or at the
//! end of the line they shared with code.

use crate::ast::*;
use crate::diag::Diagnostic;
use crate::lexer::Comment;
use crate::parser;
use crate::source::{FileId, SourceFile, Span};

/// Lines longer than this are broken where the syntax allows.
pub const WIDTH: usize = 100;
const INDENT: usize = 2;

/// Formats source text. Fails with the syntax errors if it does not parse.
pub fn format_source(text: &str) -> Result<String, Vec<Diagnostic>> {
    crate::stack::with_deep_stack(|| {
        let parsed = parser::parse(FileId(0), text);
        if !parsed.errors.is_empty() {
            return Err(parsed.errors);
        }
        Ok(format_module(&parsed.module, text))
    })
}

/// Formats a module that was parsed, without errors, from `text`.
pub fn format_module(module: &Module, text: &str) -> String {
    crate::stack::with_deep_stack(|| format_tree(module, text))
}

fn format_tree(module: &Module, text: &str) -> String {
    let mut f = Formatter {
        src: text,
        file: SourceFile::new("", text),
        comments: &module.comments,
        next: 0,
        inline: 0,
    };
    let lines = f.sequence(
        &module.items,
        text.len() as u32,
        |it| it.span,
        |a, b| !items_may_touch(a, b),
        |f, it| f.item(it),
    );
    if lines.is_empty() {
        return String::new();
    }
    let mut out = print(&Doc::Concat(lines));
    out.push('\n');
    out
}

/// Two neighbouring items of these kinds keep the spacing the author chose;
/// everything else is separated by a blank line.
fn items_may_touch(a: &Item, b: &Item) -> bool {
    fn one_line_fn(f: &FnDecl) -> bool {
        !matches!(f.body, Some(FnBody::Block(_)))
    }
    match (&a.kind, &b.kind) {
        (ItemKind::Use(_), ItemKind::Use(_)) => true,
        (ItemKind::Const(_), ItemKind::Const(_)) => true,
        (ItemKind::Fn(x), ItemKind::Fn(y)) => one_line_fn(x) && one_line_fn(y),
        _ => false,
    }
}

// ----- layout documents ---------------------------------------------------

#[derive(Clone, Debug)]
enum Doc {
    Text(String),
    /// A space, or a line break if the enclosing group is broken.
    Line,
    /// Nothing, or a line break if the enclosing group is broken.
    Soft,
    /// Always a line break.
    Hard,
    /// Indents the line breaks of its content, if the enclosing group is
    /// broken. In a flat group it does nothing, which is what lets a block
    /// "hug" the line it starts on: `f(a, fn(x) {` ... `})`.
    Indent(Box<Doc>),
    /// Laid out flat if its first line fits, otherwise broken. `force`
    /// breaks it regardless, because something inside cannot be on one line.
    /// `keep` also breaks it, because the author wrote it broken; unlike
    /// `force`, it has no effect on the layout of anything around the group
    /// (see [`has_hard`] and [`fits`]).
    Group {
        doc: Box<Doc>,
        force: bool,
        keep: bool,
    },
    Concat(Vec<Doc>),
    /// Present only when the enclosing group is broken (trailing commas).
    IfBroken(Box<Doc>),
    /// A comment to put at the end of the current line.
    Trailing(String),
}

fn text(s: impl Into<String>) -> Doc {
    Doc::Text(s.into())
}

fn concat(parts: Vec<Doc>) -> Doc {
    Doc::Concat(parts)
}

fn indent(doc: Doc) -> Doc {
    Doc::Indent(Box::new(doc))
}

fn group(doc: Doc, force: bool) -> Doc {
    Doc::Group {
        doc: Box::new(doc),
        force,
        keep: false,
    }
}

/// True if the document contains a line break that cannot be avoided.
///
/// A group that is broken only because the author broke it (`keep`) does not
/// count. If it did, a list that the formatter broke for width on one run
/// would come back as "kept" on the next run and change the layout around
/// it; formatting twice would not be the same as formatting once.
fn has_hard(doc: &Doc) -> bool {
    match doc {
        Doc::Hard => true,
        Doc::Group { force: true, .. } => true,
        Doc::Group { doc, .. } | Doc::Indent(doc) | Doc::IfBroken(doc) => has_hard(doc),
        Doc::Concat(parts) => parts.iter().any(has_hard),
        Doc::Text(_) | Doc::Line | Doc::Soft | Doc::Trailing(_) => false,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Flat,
    Break,
}

fn width(s: &str) -> usize {
    s.chars().count()
}

/// Would `first`, laid out flat, fit in `remaining` columns up to the next
/// line break? What follows it on the line (`rest`, the printer's stack)
/// counts too.
fn fits(first: &Doc, rest: &[(usize, Mode, &Doc)], remaining: usize) -> bool {
    let mut remaining = remaining as isize;
    let mut rest_idx = rest.len();
    let mut stack: Vec<(Mode, &Doc)> = vec![(Mode::Flat, first)];
    loop {
        let (mode, doc) = match stack.pop() {
            Some(x) => x,
            None => {
                if rest_idx == 0 {
                    return true;
                }
                rest_idx -= 1;
                let (_, m, d) = rest[rest_idx];
                (m, d)
            }
        };
        match doc {
            Doc::Text(s) => {
                // Of a text of several lines (a raw string) only the first
                // has to fit: what follows is on lines of its own.
                let first = s.split('\n').next().unwrap_or("");
                remaining -= width(first) as isize;
                if remaining < 0 {
                    return false;
                }
                if first.len() < s.len() {
                    return true;
                }
            }
            Doc::Line => {
                if mode == Mode::Break {
                    return true;
                }
                remaining -= 1;
                if remaining < 0 {
                    return false;
                }
            }
            Doc::Soft => {
                if mode == Mode::Break {
                    return true;
                }
            }
            Doc::Hard => return true,
            Doc::Indent(inner) => stack.push((mode, inner)),
            Doc::Concat(parts) => {
                for p in parts.iter().rev() {
                    stack.push((mode, p));
                }
            }
            Doc::Group { doc, force, .. } => {
                // A group inside the measured document is flat with it. A
                // group later on the line is free to break, so its first
                // line break ends the measurement. `keep` is ignored here,
                // for the reason given at `has_hard`.
                stack.push((if *force { Mode::Break } else { mode }, doc));
            }
            Doc::IfBroken(inner) => {
                if mode == Mode::Break {
                    stack.push((mode, inner));
                }
            }
            Doc::Trailing(_) => {}
        }
    }
}

struct Printer<'d> {
    out: String,
    col: usize,
    /// Indentation owed to the current line. It is written before the line's
    /// first text, so empty lines carry no trailing spaces.
    pending: usize,
    at_line_start: bool,
    /// Comments waiting for the end of the current line.
    trailing: Vec<&'d str>,
}

impl<'d> Printer<'d> {
    fn start_line(&mut self) {
        if self.at_line_start {
            for _ in 0..self.pending {
                self.out.push(' ');
            }
            self.col = self.pending;
            self.at_line_start = false;
        }
    }

    fn write(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        self.start_line();
        self.out.push_str(s);
        match s.rfind('\n') {
            Some(at) => self.col = width(&s[at + 1..]),
            None => self.col += width(s),
        }
    }

    fn trim_line_end(&mut self) {
        while self.out.ends_with(' ') {
            self.out.pop();
        }
    }

    fn flush_trailing(&mut self) {
        for c in std::mem::take(&mut self.trailing) {
            self.trim_line_end();
            if self.at_line_start {
                self.start_line();
            } else {
                self.out.push(' ');
            }
            self.out.push_str(c);
        }
    }

    fn newline(&mut self, indent: usize) {
        self.flush_trailing();
        self.trim_line_end();
        self.out.push('\n');
        self.col = 0;
        self.pending = indent;
        self.at_line_start = true;
    }
}

fn print(doc: &Doc) -> String {
    let mut p = Printer {
        out: String::new(),
        col: 0,
        pending: 0,
        at_line_start: true,
        trailing: Vec::new(),
    };
    let mut stack: Vec<(usize, Mode, &Doc)> = vec![(0, Mode::Break, doc)];
    while let Some((ind, mode, d)) = stack.pop() {
        match d {
            Doc::Text(s) => p.write(s),
            Doc::Line => {
                if mode == Mode::Flat {
                    p.write(" ");
                } else {
                    p.newline(ind);
                }
            }
            Doc::Soft => {
                if mode == Mode::Break {
                    p.newline(ind);
                }
            }
            Doc::Hard => p.newline(ind),
            Doc::Indent(inner) => {
                let next = if mode == Mode::Break {
                    ind + INDENT
                } else {
                    ind
                };
                stack.push((next, mode, inner));
            }
            Doc::Concat(parts) => {
                for part in parts.iter().rev() {
                    stack.push((ind, mode, part));
                }
            }
            Doc::Group { doc, force, keep } => {
                let used = if p.at_line_start { p.pending } else { p.col };
                let flat = !*force && !*keep && fits(doc, &stack, WIDTH.saturating_sub(used));
                stack.push((ind, if flat { Mode::Flat } else { Mode::Break }, doc));
            }
            Doc::IfBroken(inner) => {
                if mode == Mode::Break {
                    stack.push((ind, mode, inner));
                }
            }
            Doc::Trailing(c) => p.trailing.push(c),
        }
    }
    p.flush_trailing();
    p.out
}

/// Prints a document on one line, for expressions inside string literals.
fn print_flat(doc: &Doc, out: &mut String) {
    match doc {
        Doc::Text(s) => out.push_str(s),
        Doc::Line | Doc::Hard => out.push(' '),
        Doc::Soft | Doc::IfBroken(_) | Doc::Trailing(_) => {}
        Doc::Indent(d) | Doc::Group { doc: d, .. } => print_flat(d, out),
        Doc::Concat(parts) => parts.iter().for_each(|p| print_flat(p, out)),
    }
}

// ----- tree to document ---------------------------------------------------

struct Formatter<'a> {
    src: &'a str,
    file: SourceFile,
    comments: &'a [Comment],
    /// Index of the first comment not yet printed.
    next: usize,
    /// Above zero while formatting an expression inside a string literal,
    /// where everything must stay on one line.
    inline: u32,
}

impl<'a> Formatter<'a> {
    fn line(&self, offset: u32) -> usize {
        self.file.line_index(offset.min(self.src.len() as u32))
    }

    fn slice(&self, span: Span) -> &'a str {
        &self.src[span.lo as usize..span.hi as usize]
    }

    fn end_line(&self, span: Span) -> usize {
        self.line(span.hi.saturating_sub(1).max(span.lo))
    }

    fn pending_comment(&self) -> Option<&'a Comment> {
        self.comments.get(self.next)
    }

    /// True if a comment that is not yet printed lies inside `span`.
    fn comment_inside(&self, span: Span) -> bool {
        self.pending_comment()
            .is_some_and(|c| c.span.lo >= span.lo && c.span.lo < span.hi)
    }

    /// Lays out line-level elements (items, statements, fields, arms), one
    /// per line, with their comments and the blank lines between them.
    /// `end` is the offset where the enclosing construct closes; comments
    /// before it belong to this sequence.
    fn sequence<T>(
        &mut self,
        items: &[T],
        end: u32,
        span_of: impl Fn(&T) -> Span,
        force_blank: impl Fn(&T, &T) -> bool,
        mut build: impl FnMut(&mut Self, &T) -> Doc,
    ) -> Vec<Doc> {
        fn push_line(out: &mut Vec<Doc>, blank: bool, doc: Doc) {
            if !out.is_empty() {
                out.push(Doc::Hard);
                if blank {
                    out.push(Doc::Hard);
                }
            }
            out.push(doc);
        }

        let mut out: Vec<Doc> = Vec::new();
        let mut prev_line: Option<usize> = None;
        for (i, item) in items.iter().enumerate() {
            let span = span_of(item);
            let mut leading: Vec<&Comment> = Vec::new();
            while let Some(c) = self.pending_comment()
                && c.span.lo < span.lo
            {
                leading.push(c);
                self.next += 1;
            }

            // Where does a blank line go? Wherever the source had one between
            // the previous element, the comments, and this element. If a
            // blank line is required and the source had none, it goes first.
            let mut lines: Vec<usize> = leading.iter().map(|c| self.line(c.span.lo)).collect();
            lines.push(self.line(span.lo));
            let mut blank = vec![false; lines.len()];
            let mut p = prev_line;
            for (k, &l) in lines.iter().enumerate() {
                if p.is_some_and(|pl| l > pl + 1) {
                    blank[k] = true;
                }
                p = Some(l);
            }
            if i > 0 && force_blank(&items[i - 1], item) && !blank.iter().any(|&b| b) {
                blank[0] = true;
            }

            for (k, c) in leading.iter().enumerate() {
                push_line(&mut out, blank[k], text(c.text.clone()));
            }
            let doc = build(self, item);

            // Comments on the element's last line, and any inside it that no
            // inner layout claimed, follow it.
            let end_line = self.end_line(span);
            let mut parts = vec![doc];
            let mut first = true;
            while let Some(c) = self.pending_comment()
                && c.span.lo < end
                && (c.span.lo < span.hi || self.line(c.span.lo) == end_line)
            {
                if first {
                    parts.push(Doc::Trailing(c.text.clone()));
                } else {
                    parts.push(Doc::Hard);
                    parts.push(text(c.text.clone()));
                }
                first = false;
                self.next += 1;
            }
            push_line(&mut out, blank[leading.len()], concat(parts));
            prev_line = Some(end_line);
        }

        while let Some(c) = self.pending_comment()
            && c.span.lo < end
        {
            let line = self.line(c.span.lo);
            let blank = prev_line.is_some_and(|p| line > p + 1);
            push_line(&mut out, blank, text(c.text.clone()));
            prev_line = Some(line);
            self.next += 1;
        }
        out
    }

    /// `open item, item close`, broken one item per line when it does not
    /// fit, when `keep` is set (the author wrote it broken), or when a
    /// comment sits inside.
    #[allow(clippy::too_many_arguments)]
    fn delimited<T>(
        &mut self,
        open: &str,
        close: &str,
        items: &[T],
        span: Span,
        keep: bool,
        span_of: impl Fn(&T) -> Span,
        mut build: impl FnMut(&mut Self, &T) -> Doc,
    ) -> Doc {
        if items.is_empty() && !self.comment_inside(span) {
            return text(format!("{open}{close}"));
        }
        if self.inline == 0 && self.comment_inside(span) {
            let mut inner: Vec<Doc> = Vec::new();
            for item in items {
                let ispan = span_of(item);
                while let Some(c) = self.pending_comment()
                    && c.span.lo < ispan.lo
                {
                    inner.push(Doc::Hard);
                    inner.push(text(c.text.clone()));
                    self.next += 1;
                }
                inner.push(Doc::Hard);
                inner.push(build(self, item));
                inner.push(text(","));
                let end_line = self.end_line(ispan);
                if let Some(c) = self.pending_comment()
                    && c.span.lo < span.hi
                    && c.span.lo >= ispan.hi
                    && self.line(c.span.lo) == end_line
                {
                    inner.push(Doc::Trailing(c.text.clone()));
                    self.next += 1;
                }
            }
            while let Some(c) = self.pending_comment()
                && c.span.lo < span.hi
            {
                inner.push(Doc::Hard);
                inner.push(text(c.text.clone()));
                self.next += 1;
            }
            return group(
                concat(vec![
                    text(open),
                    indent(concat(inner)),
                    Doc::Hard,
                    text(close),
                ]),
                true,
            );
        }

        let mut docs: Vec<Doc> = Vec::with_capacity(items.len());
        for item in items {
            docs.push(build(self, item));
        }
        // A multi-line element anywhere but last forces one element per line.
        // In last place it may hug the closing bracket instead.
        let last = docs.len() - 1;
        let force = docs[..last].iter().any(has_hard);
        let mut inner = vec![Doc::Soft];
        for (i, d) in docs.into_iter().enumerate() {
            if i > 0 {
                inner.push(text(","));
                inner.push(Doc::Line);
            }
            inner.push(d);
        }
        Doc::Group {
            doc: Box::new(concat(vec![
                text(open),
                indent(concat(inner)),
                Doc::IfBroken(Box::new(text(","))),
                Doc::Soft,
                text(close),
            ])),
            force,
            keep,
        }
    }

    // ----- items ------------------------------------------------------------

    fn item(&mut self, it: &Item) -> Doc {
        match &it.kind {
            ItemKind::Use(u) => {
                let mut s = format!("use {}", join(&u.path, "."));
                if let Some(names) = &u.names {
                    s.push_str(&format!(".{{{}}}", join(names, ", ")));
                }
                text(s)
            }
            ItemKind::Fn(f) => self.fn_decl(f),
            ItemKind::Struct(s) => {
                let mut head = String::new();
                if s.public {
                    head.push_str("pub ");
                }
                head.push_str(&format!(
                    "struct {}{}",
                    s.name.name,
                    type_params(&s.type_params)
                ));
                let lines = self.sequence(
                    &s.fields,
                    s.close.lo,
                    |f| f.span,
                    |_, _| false,
                    |f, field| {
                        let mut t = String::new();
                        if field.public {
                            t.push_str("pub ");
                        }
                        if field.mutable {
                            t.push_str("var ");
                        }
                        t.push_str(&format!("{}: {}", field.name.name, f.ty(&field.ty)));
                        text(t)
                    },
                );
                braces(head, lines)
            }
            ItemKind::Enum(e) => {
                let mut head = String::new();
                if e.public {
                    head.push_str("pub ");
                }
                head.push_str(&format!(
                    "enum {}{}",
                    e.name.name,
                    type_params(&e.type_params)
                ));
                let lines = self.sequence(
                    &e.variants,
                    e.close.lo,
                    |v| v.span,
                    |_, _| false,
                    |f, v| {
                        let mut t = v.name.name.clone();
                        if !v.fields.is_empty() {
                            let fields: Vec<String> = v
                                .fields
                                .iter()
                                .map(|vf| match &vf.name {
                                    Some(n) => format!("{}: {}", n.name, f.ty(&vf.ty)),
                                    None => f.ty(&vf.ty),
                                })
                                .collect();
                            t.push_str(&format!("({})", fields.join(", ")));
                        }
                        text(t)
                    },
                );
                braces(head, lines)
            }
            ItemKind::Const(c) => {
                let mut head = String::new();
                if c.public {
                    head.push_str("pub ");
                }
                head.push_str(&format!("let {}", c.name.name));
                if let Some(t) = &c.ty {
                    head.push_str(&format!(": {}", self.ty(t)));
                }
                head.push_str(" = ");
                concat(vec![text(head), self.expr(&c.value)])
            }
            ItemKind::Test(t) => concat(vec![
                text(format!("test \"{}\" ", t.raw_name)),
                self.block(&t.body),
            ]),
        }
    }

    fn fn_decl(&mut self, f: &FnDecl) -> Doc {
        let mut head = String::new();
        if f.public {
            head.push_str("pub ");
        }
        head.push_str("fn ");
        if let Some(o) = &f.owner {
            head.push_str(&format!("{}{}.", o.name.name, type_params(&o.type_params)));
        }
        head.push_str(&f.name.name);
        head.push_str(&type_params(&f.type_params));
        let mut parts = vec![text(head), self.params(&f.params, f.params_span)];
        if let Some(r) = &f.ret {
            parts.push(text(format!(" -> {}", self.ty(r))));
        }
        if let Some(body) = &f.body {
            parts.push(self.fn_body(body));
        }
        concat(parts)
    }

    /// ` { ... }` or ` => expr`.
    fn fn_body(&mut self, body: &FnBody) -> Doc {
        match body {
            FnBody::Block(b) => concat(vec![text(" "), self.block(b)]),
            FnBody::Expr(e) => {
                let value = self.expr(e);
                if has_hard(&value) {
                    concat(vec![text(" => "), value])
                } else {
                    // Too long for the line: continue on the next one.
                    concat(vec![
                        text(" =>"),
                        group(indent(concat(vec![Doc::Line, value])), false),
                    ])
                }
            }
        }
    }

    fn params(&mut self, params: &[Param], span: Span) -> Doc {
        self.delimited(
            "(",
            ")",
            params,
            span,
            false,
            |p| {
                p.ty.as_ref()
                    .map_or(p.name.span, |t| p.name.span.to(t.span))
            },
            |f, p| match &p.ty {
                Some(t) => text(format!("{}: {}", p.name.name, f.ty(t))),
                None => text(p.name.name.clone()),
            },
        )
    }

    // ----- types and patterns (always on one line) ------------------------------

    fn ty(&self, t: &TypeExpr) -> String {
        match &t.kind {
            TypeKind::Named { path, name, args } => {
                let mut s = String::new();
                for p in path {
                    s.push_str(&p.name);
                    s.push('.');
                }
                s.push_str(&name.name);
                if !args.is_empty() {
                    let a: Vec<String> = args.iter().map(|x| self.ty(x)).collect();
                    s.push_str(&format!("[{}]", a.join(", ")));
                }
                s
            }
            TypeKind::Tuple(items) => {
                let a: Vec<String> = items.iter().map(|x| self.ty(x)).collect();
                format!("({})", a.join(", "))
            }
            TypeKind::Fn { params, ret } => {
                let a: Vec<String> = params.iter().map(|x| self.ty(x)).collect();
                match ret {
                    Some(r) => format!("fn({}) -> {}", a.join(", "), self.ty(r)),
                    None => format!("fn({})", a.join(", ")),
                }
            }
            TypeKind::Option(inner) => {
                // `fn() -> T?` would give the `?` to `T`.
                if matches!(inner.kind, TypeKind::Fn { .. }) {
                    format!("({})?", self.ty(inner))
                } else {
                    format!("{}?", self.ty(inner))
                }
            }
            TypeKind::Error => self.slice(t.span).to_string(),
        }
    }

    fn pat(&self, p: &Pattern) -> String {
        match &p.kind {
            PatKind::Wildcard => "_".to_string(),
            PatKind::Bind(n) => n.clone(),
            PatKind::Int { negative, .. } => {
                let s = self.slice(p.span);
                if *negative {
                    format!("-{}", s[1..].trim_start())
                } else {
                    s.to_string()
                }
            }
            PatKind::Char(_) => self.slice(p.span).to_string(),
            PatKind::Str { raw, .. } => format!("\"{raw}\""),
            PatKind::Bool(b) => b.to_string(),
            PatKind::Variant {
                qualifier,
                name,
                args,
            } => {
                let mut s = String::new();
                for q in qualifier {
                    s.push_str(&q.name);
                    s.push('.');
                }
                s.push_str(&name.name);
                if let Some(args) = args {
                    let a: Vec<String> = args.iter().map(|x| self.pat(x)).collect();
                    s.push_str(&format!("({})", a.join(", ")));
                }
                s
            }
            PatKind::Tuple(items) => {
                let a: Vec<String> = items.iter().map(|x| self.pat(x)).collect();
                format!("({})", a.join(", "))
            }
            PatKind::Or(alts) => {
                let a: Vec<String> = alts.iter().map(|x| self.pat(x)).collect();
                a.join(" | ")
            }
            PatKind::Error => self.slice(p.span).to_string(),
        }
    }

    // ----- blocks and statements --------------------------------------------------

    fn block(&mut self, b: &Block) -> Doc {
        if self.inline > 0 {
            let mut parts = vec![text("{")];
            for s in &b.stmts {
                parts.push(text(" "));
                parts.push(self.stmt(s));
            }
            parts.push(text(if b.stmts.is_empty() { "}" } else { " }" }));
            return concat(parts);
        }
        let lines = self.sequence(
            &b.stmts,
            b.span.hi.saturating_sub(1),
            |s| s.span,
            |_, _| false,
            |f, s| f.stmt(s),
        );
        braces(String::new(), lines)
    }

    fn stmt(&mut self, s: &Stmt) -> Doc {
        match &s.kind {
            StmtKind::Let {
                pat,
                ty,
                value,
                else_block,
            } => {
                let mut head = format!("let {}", self.pat(pat));
                if let Some(t) = ty {
                    head.push_str(&format!(": {}", self.ty(t)));
                }
                head.push_str(" = ");
                let mut parts = vec![text(head), self.expr(value)];
                if let Some(b) = else_block {
                    parts.push(text(" else "));
                    parts.push(self.block(b));
                }
                concat(parts)
            }
            StmtKind::Var { name, ty, value } => {
                let mut head = format!("var {}", name.name);
                if let Some(t) = ty {
                    head.push_str(&format!(": {}", self.ty(t)));
                }
                head.push_str(" = ");
                concat(vec![text(head), self.expr(value)])
            }
            StmtKind::Assign { target, op, value } => {
                let op = match op {
                    Some(o) => format!(" {}= ", o.symbol()),
                    None => " = ".to_string(),
                };
                concat(vec![self.expr(target), text(op), self.expr(value)])
            }
            StmtKind::While { cond, body } => concat(vec![
                text("while "),
                self.cond(cond),
                text(" "),
                self.block(body),
            ]),
            StmtKind::For {
                pat,
                iter,
                range,
                body,
            } => {
                let mut parts = vec![text(format!("for {} in ", self.pat(pat))), self.expr(iter)];
                if let Some(r) = range {
                    parts.push(text(if r.inclusive { "..=" } else { ".." }));
                    parts.push(self.expr(&r.end));
                }
                parts.push(text(" "));
                parts.push(self.block(body));
                concat(parts)
            }
            StmtKind::Break => text("break"),
            StmtKind::Continue => text("continue"),
            StmtKind::Return(None) => text("return"),
            StmtKind::Return(Some(e)) => concat(vec![text("return "), self.expr(e)]),
            StmtKind::Assert { cond, message } => {
                let mut parts = vec![text("assert "), self.expr(cond)];
                if let Some(m) = message {
                    parts.push(text(", "));
                    parts.push(self.expr(m));
                }
                concat(parts)
            }
            StmtKind::Expr(e) => match &e.kind {
                // An `if` used as a statement is always written out in full.
                ExprKind::If { .. } => self.if_expr(e, true),
                _ => self.expr(e),
            },
            StmtKind::Error => text(self.slice(s.span)),
        }
    }

    fn cond(&mut self, c: &Cond) -> Doc {
        match c {
            Cond::Expr(e) => self.expr(e),
            Cond::Let { pat, value } => concat(vec![
                text(format!("let {} = ", self.pat(pat))),
                self.expr(value),
            ]),
        }
    }

    // ----- expressions ----------------------------------------------------------------

    fn expr(&mut self, e: &Expr) -> Doc {
        // A comment in the middle of an expression (`a + // why` at the end
        // of a line) stays where it is: at the end of the line before this
        // operand. The line break after it is then forced.
        if self
            .pending_comment()
            .is_some_and(|c| c.span.lo < e.span.lo)
        {
            let mut parts: Vec<Doc> = Vec::new();
            while let Some(c) = self.pending_comment()
                && c.span.lo < e.span.lo
            {
                if parts.is_empty() {
                    parts.push(Doc::Trailing(c.text.clone()));
                } else {
                    parts.push(text(c.text.clone()));
                }
                parts.push(Doc::Hard);
                self.next += 1;
            }
            parts.push(self.expr_without_comments(e));
            return concat(parts);
        }
        self.expr_without_comments(e)
    }

    fn expr_without_comments(&mut self, e: &Expr) -> Doc {
        match &e.kind {
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Char(_) => text(self.slice(e.span)),
            ExprKind::Bool(b) => text(b.to_string()),
            ExprKind::Str(pieces) if matches!(pieces.as_slice(), [StrPiece::Raw(_)]) => {
                // Kept exactly as written: every character is content.
                text(self.slice(e.span))
            }
            ExprKind::Str(pieces) => {
                let mut s = String::from("\"");
                for p in pieces {
                    match p {
                        StrPiece::Lit { raw, .. } | StrPiece::Raw(raw) => s.push_str(raw),
                        StrPiece::Expr(inner) => {
                            self.inline += 1;
                            let doc = self.expr(inner);
                            self.inline -= 1;
                            s.push('{');
                            print_flat(&doc, &mut s);
                            s.push('}');
                        }
                    }
                }
                s.push('"');
                text(s)
            }
            ExprKind::Name(n) => text(n.clone()),
            ExprKind::TypeName { name, args } => {
                if args.is_empty() {
                    text(name.clone())
                } else {
                    let a: Vec<String> = args.iter().map(|x| self.ty(x)).collect();
                    text(format!("{name}[{}]", a.join(", ")))
                }
            }
            ExprKind::Unit => text("()"),
            ExprKind::Paren(inner) => concat(vec![text("("), self.expr(inner), text(")")]),
            ExprKind::Tuple(items) => {
                self.delimited("(", ")", items, e.span, false, |x| x.span, |f, x| f.expr(x))
            }
            ExprKind::List { items } => {
                let keep = self.broken_after_open(e.span, items.first().map(|x| x.span));
                self.delimited("[", "]", items, e.span, keep, |x| x.span, |f, x| f.expr(x))
            }
            ExprKind::Map { entries } => {
                if entries.is_empty() && !self.comment_inside(e.span) {
                    return text("[:]");
                }
                let keep = self.broken_after_open(e.span, entries.first().map(|x| x.0.span));
                self.delimited(
                    "[",
                    "]",
                    entries,
                    e.span,
                    keep,
                    |(k, v)| k.span.to(v.span),
                    |f, (k, v)| concat(vec![f.expr(k), text(": "), f.expr(v)]),
                )
            }
            ExprKind::Unary { op, expr } => {
                let prefix = match op {
                    UnOp::Neg => "-",
                    UnOp::BitNot => "~",
                    UnOp::Not => "not ",
                };
                // `- -x` must not become `--x`.
                let double_minus =
                    *op == UnOp::Neg && matches!(expr.kind, ExprKind::Unary { op: UnOp::Neg, .. });
                let prefix = if double_minus { "- " } else { prefix };
                concat(vec![text(prefix), self.expr(expr)])
            }
            ExprKind::Binary { .. } => self.binary_chain(e),
            ExprKind::Field { .. }
            | ExprKind::TupleField { .. }
            | ExprKind::Call { .. }
            | ExprKind::Index { .. }
            | ExprKind::Try(_) => self.postfix_chain(e),
            ExprKind::If { .. } => self.if_expr(e, false),
            ExprKind::Match {
                scrutinee,
                arms,
                close,
            } => {
                let head = concat(vec![text("match "), self.expr(scrutinee), text(" ")]);
                if self.inline > 0 {
                    let mut parts = vec![head, text("{")];
                    for (i, a) in arms.iter().enumerate() {
                        parts.push(text(if i == 0 { " " } else { ", " }));
                        parts.push(self.arm(a));
                    }
                    parts.push(text(if arms.is_empty() { "}" } else { " }" }));
                    return concat(parts);
                }
                let lines =
                    self.sequence(arms, close.lo, |a| a.span, |_, _| false, |f, a| f.arm(a));
                concat(vec![head, braces(String::new(), lines)])
            }
            ExprKind::Block(b) => self.block(b),
            ExprKind::Lambda {
                params,
                params_span,
                ret,
                body,
            } => {
                let mut parts = vec![text("fn"), self.params(params, *params_span)];
                if let Some(r) = ret {
                    parts.push(text(format!(" -> {}", self.ty(r))));
                }
                match &**body {
                    FnBody::Block(b) => {
                        parts.push(text(" "));
                        parts.push(self.block(b));
                    }
                    FnBody::Expr(value) => {
                        parts.push(text(" => "));
                        parts.push(self.expr(value));
                    }
                }
                concat(parts)
            }
            ExprKind::Error => text(self.slice(e.span)),
        }
    }

    /// True if the source has a line break between the opening bracket of a
    /// list or map literal and its first element. Such a literal stays one
    /// element per line: a table of data keeps its shape.
    fn broken_after_open(&self, whole: Span, first: Option<Span>) -> bool {
        match first {
            Some(f) if self.inline == 0 => self.line(f.lo) > self.line(whole.lo),
            _ => false,
        }
    }

    fn arm(&mut self, a: &Arm) -> Doc {
        let mut parts = vec![text(self.pat(&a.pat))];
        if let Some(g) = &a.guard {
            parts.push(text(" if "));
            parts.push(self.expr(g));
        }
        parts.push(text(" => "));
        parts.push(self.expr(&a.body));
        concat(parts)
    }

    /// `a + b - c`: operators of one precedence level form one group that
    /// breaks before each operator. A chain that contains `-` breaks after
    /// its operators instead, because a line starting with `-` would be read
    /// as a new statement.
    fn binary_chain(&mut self, e: &Expr) -> Doc {
        let ExprKind::Binary { op, .. } = &e.kind else {
            return self.expr(e);
        };
        let level = op.precedence();
        let mut operands: Vec<&Expr> = Vec::new();
        let mut ops: Vec<BinOp> = Vec::new();
        let mut cur = e;
        // Walk down the left spine while the level stays the same.
        while let ExprKind::Binary { op, lhs, rhs } = &cur.kind {
            if op.precedence() != level {
                break;
            }
            operands.push(rhs);
            ops.push(*op);
            cur = lhs;
        }
        operands.push(cur);
        operands.reverse();
        ops.reverse();

        let docs: Vec<Doc> = operands.iter().map(|x| self.expr(x)).collect();
        let last = docs.len() - 1;
        let force = docs[..last].iter().any(has_hard);
        let mut iter = docs.into_iter();
        let first = iter.next().expect("a binary expression has operands");
        let mut rest: Vec<Doc> = Vec::new();
        let operators_trail = ops.contains(&BinOp::Sub);
        for (op, d) in ops.iter().zip(iter) {
            if operators_trail {
                rest.push(text(format!(" {}", op.symbol())));
                rest.push(Doc::Line);
            } else {
                rest.push(Doc::Line);
                rest.push(text(format!("{} ", op.symbol())));
            }
            rest.push(d);
        }
        group(concat(vec![first, indent(concat(rest))]), force)
    }

    /// `base.field.method(args)[i]?`: when there are two or more method
    /// calls and the chain does not fit, it breaks before each `.method`.
    fn postfix_chain(&mut self, e: &Expr) -> Doc {
        // Collect the chain from the outside in.
        let mut segments: Vec<&Expr> = Vec::new();
        let mut cur = e;
        loop {
            match &cur.kind {
                ExprKind::Field { base, .. }
                | ExprKind::TupleField { base, .. }
                | ExprKind::Index { base, .. }
                | ExprKind::Try(base) => {
                    segments.push(cur);
                    cur = base;
                }
                ExprKind::Call { callee, .. } => {
                    segments.push(cur);
                    cur = callee;
                }
                _ => break,
            }
        }
        segments.reverse();
        let base_is_simple = matches!(cur.kind, ExprKind::Name(_) | ExprKind::TypeName { .. });
        let base = self.expr(cur);

        // A method call is a field segment directly followed by a call.
        let is_method = |i: usize| {
            matches!(segments[i].kind, ExprKind::Field { .. })
                && segments
                    .get(i + 1)
                    .is_some_and(|n| matches!(n.kind, ExprKind::Call { .. }))
        };
        let methods = (0..segments.len()).filter(|&i| is_method(i)).count();
        let breakable = methods >= 2 && self.inline == 0;

        let mut head: Vec<Doc> = vec![base];
        let mut tail: Vec<Doc> = Vec::new();
        let mut seen_method = false;
        let mut head_has_call = false;
        let mut hard: Vec<bool> = Vec::new();
        for (i, seg) in segments.iter().enumerate() {
            // A comment before the name (`a. // why` and then the name on
            // the next line) goes to the end of the line before `.name`.
            let name_at = match &seg.kind {
                ExprKind::Field { name, .. } => Some(name.span.lo),
                ExprKind::TupleField { index_span, .. } => Some(index_span.lo),
                _ => None,
            };
            let mut before: Vec<Doc> = Vec::new();
            while let (Some(c), Some(at)) = (self.pending_comment(), name_at)
                && c.span.lo < at
            {
                if before.is_empty() {
                    before.push(Doc::Trailing(c.text.clone()));
                } else {
                    before.push(text(c.text.clone()));
                }
                before.push(Doc::Hard);
                self.next += 1;
            }
            let doc = match &seg.kind {
                ExprKind::Field { name, .. } => text(format!(".{}", name.name)),
                // `1 .5` is element 5 of `1`; without the space it would
                // read as the number 1.5.
                ExprKind::TupleField { index, .. }
                    if i == 0 && matches!(cur.kind, ExprKind::Int(_)) =>
                {
                    text(format!(" .{index}"))
                }
                ExprKind::TupleField { index, .. } => text(format!(".{index}")),
                ExprKind::Index { index, .. } => {
                    concat(vec![text("["), self.expr(index), text("]")])
                }
                ExprKind::Try(_) => text("?"),
                ExprKind::Call { callee, args } => {
                    let list = Span {
                        file: seg.span.file,
                        lo: callee.span.hi,
                        hi: seg.span.hi,
                    };
                    self.call_args(args, list)
                }
                _ => text(""),
            };
            let doc = if before.is_empty() {
                doc
            } else {
                before.push(doc);
                indent(concat(before))
            };
            hard.push(has_hard(&doc));
            if !breakable {
                head.push(doc);
                continue;
            }
            if is_method(i) {
                // The first method stays on the first line when what comes
                // before it is just a name and fields: `self.items()`.
                let attach = !seen_method && base_is_simple && !head_has_call;
                seen_method = true;
                if attach {
                    head.push(doc);
                } else {
                    tail.push(Doc::Soft);
                    tail.push(doc);
                }
            } else if tail.is_empty() {
                if matches!(seg.kind, ExprKind::Call { .. }) && !seen_method {
                    head_has_call = true;
                }
                head.push(doc);
            } else {
                tail.push(doc);
            }
        }
        if tail.is_empty() {
            return concat(head);
        }
        let last = hard.len() - 1;
        let force = hard[..last].iter().any(|&h| h);
        head.push(indent(concat(tail)));
        group(concat(head), force)
    }

    /// The arguments of a call. `span` runs from `(` to `)`.
    fn call_args(&mut self, args: &[Arg], span: Span) -> Doc {
        // A single list or map argument hugs the parentheses:
        // `parse([` ... `])`.
        if let [only] = args
            && only.name.is_none()
            && matches!(
                only.value.kind,
                ExprKind::List { .. } | ExprKind::Map { .. }
            )
            && !self.comment_inside(span)
        {
            return concat(vec![text("("), self.expr(&only.value), text(")")]);
        }
        self.delimited(
            "(",
            ")",
            args,
            span,
            false,
            |a| {
                a.name
                    .as_ref()
                    .map_or(a.value.span, |n| n.span.to(a.value.span))
            },
            |f, a| match &a.name {
                Some(n) => concat(vec![text(format!("{}: ", n.name)), f.expr(&a.value)]),
                None => f.expr(&a.value),
            },
        )
    }

    /// An `if` with its `else` chain. In statement position it is always
    /// written over several lines. As a value it may sit on one line when
    /// every branch is a single expression: `if a { 1 } else { 2 }`.
    fn if_expr(&mut self, e: &Expr, statement: bool) -> Doc {
        if self.inline == 0 && !statement && !self.comment_inside(e.span) && simple_if(e) {
            return self.simple_if_expr(e);
        }
        let mut parts: Vec<Doc> = Vec::new();
        let mut cur = e;
        while let ExprKind::If { cond, then, else_ } = &cur.kind {
            parts.push(text("if "));
            parts.push(self.cond(cond));
            parts.push(text(" "));
            parts.push(self.block(then));
            match else_ {
                None => break,
                Some(next) => {
                    parts.push(text(" else "));
                    match &next.kind {
                        ExprKind::If { .. } => cur = next,
                        _ => {
                            parts.push(self.expr(next));
                            break;
                        }
                    }
                }
            }
        }
        concat(parts)
    }

    /// An `if`/`else` chain whose branches are single expressions, with no
    /// comments inside. Each condition and branch is laid out once; the
    /// pieces then go on one line if they can, or into ordinary blocks.
    fn simple_if_expr(&mut self, e: &Expr) -> Doc {
        // (condition, value) per `if`, then the value of the final `else`.
        let mut branches: Vec<(Doc, Doc)> = Vec::new();
        let mut last: Option<Doc> = None;
        let mut cur = e;
        while let ExprKind::If { cond, then, else_ } = &cur.kind {
            let c = self.cond(cond);
            let v = self.branch_value(then);
            branches.push((c, v));
            match else_.as_deref() {
                Some(
                    next @ Expr {
                        kind: ExprKind::If { .. },
                        ..
                    },
                ) => cur = next,
                Some(Expr {
                    kind: ExprKind::Block(b),
                    ..
                }) => {
                    last = Some(self.branch_value(b));
                    break;
                }
                _ => break,
            }
        }
        let one_line = !branches.iter().any(|(c, v)| has_hard(c) || has_hard(v))
            && !last.as_ref().is_some_and(has_hard);

        let wrap = |value: Doc| -> Doc {
            if one_line {
                concat(vec![
                    text("{"),
                    indent(concat(vec![Doc::Line, value])),
                    Doc::Line,
                    text("}"),
                ])
            } else {
                braces(String::new(), vec![value])
            }
        };
        let mut parts: Vec<Doc> = Vec::new();
        for (i, (c, v)) in branches.into_iter().enumerate() {
            parts.push(text(if i == 0 { "if " } else { " else if " }));
            parts.push(c);
            parts.push(text(" "));
            parts.push(wrap(v));
        }
        if let Some(v) = last {
            parts.push(text(" else "));
            parts.push(wrap(v));
        }
        if one_line {
            group(concat(parts), false)
        } else {
            concat(parts)
        }
    }

    /// The single expression of a simple branch.
    fn branch_value(&mut self, b: &Block) -> Doc {
        match b.stmts.first() {
            Some(Stmt {
                kind: StmtKind::Expr(x),
                ..
            }) => self.expr(x),
            _ => text(""),
        }
    }
}

/// True if every branch of an `if`/`else` chain is one expression and the
/// chain ends in an `else`.
fn simple_if(e: &Expr) -> bool {
    fn one_expr(b: &Block) -> bool {
        matches!(b.stmts.as_slice(), [Stmt { kind: StmtKind::Expr(x), .. }] if !matches!(x.kind, ExprKind::If { .. }))
    }
    let ExprKind::If { then, else_, .. } = &e.kind else {
        return false;
    };
    if !one_expr(then) {
        return false;
    }
    match else_ {
        None => false,
        Some(next) => match &next.kind {
            ExprKind::If { .. } => simple_if(next),
            ExprKind::Block(b) => one_expr(b),
            _ => false,
        },
    }
}

/// `head {` lines `}`, or `head {}` when there is nothing inside.
fn braces(head: String, lines: Vec<Doc>) -> Doc {
    let open = if head.is_empty() {
        "{".to_string()
    } else {
        format!("{head} {{")
    };
    if lines.is_empty() {
        return text(format!("{open}}}"));
    }
    let mut inner = vec![Doc::Hard];
    inner.extend(lines);
    group(
        concat(vec![
            text(open),
            indent(concat(inner)),
            Doc::Hard,
            text("}"),
        ]),
        true,
    )
}

fn join(names: &[Ident], sep: &str) -> String {
    names
        .iter()
        .map(|i| i.name.as_str())
        .collect::<Vec<_>>()
        .join(sep)
}

fn type_params(params: &[Ident]) -> String {
    if params.is_empty() {
        String::new()
    } else {
        format!("[{}]", join(params, ", "))
    }
}
