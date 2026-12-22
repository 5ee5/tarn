//! The parser: tokens to syntax tree.
//!
//! Hand-written recursive descent. Two rules keep the error output useful:
//!
//! - After reporting an error the parser is *recovering*: further errors are
//!   swallowed until it reaches a point where it can trust the input again
//!   (the end of a statement, list element, match arm or item).
//! - Every loop either consumes a token or stops, so no input can hang it, and
//!   nesting is capped so no input can overflow the stack.

use crate::ast::*;
use crate::diag::Diagnostic;
use crate::lexer::{self, StrTok, Token, TokenKind};
use crate::source::{FileId, Span};

pub struct Parsed {
    pub module: Module,
    pub errors: Vec<Diagnostic>,
}

/// Parses one source file. Lexical errors are included in the result.
pub fn parse(file: FileId, text: &str) -> Parsed {
    crate::stack::with_deep_stack(|| parse_module(file, text))
}

fn parse_module(file: FileId, text: &str) -> Parsed {
    let lexed = lexer::lex(file, text);
    let mut p = Parser {
        text,
        toks: lexed.tokens,
        pos: 0,
        lex_errors: lexed.errors.len(),
        errors: lexed.errors,
        next_id: 0,
        recovering: false,
        unclosed_at: None,
        depth: 0,
    };
    let items = p.module();
    Parsed {
        module: Module {
            file,
            items,
            comments: lexed.comments,
            node_count: p.next_id,
        },
        errors: p.errors,
    }
}

/// Parses a single expression, for the REPL and for tests.
pub fn parse_expr(file: FileId, text: &str) -> (Expr, Vec<Diagnostic>) {
    crate::stack::with_deep_stack(|| parse_one_expr(file, text))
}

fn parse_one_expr(file: FileId, text: &str) -> (Expr, Vec<Diagnostic>) {
    let lexed = lexer::lex(file, text);
    let mut p = Parser {
        text,
        toks: lexed.tokens,
        pos: 0,
        lex_errors: lexed.errors.len(),
        errors: lexed.errors,
        next_id: 0,
        recovering: false,
        unclosed_at: None,
        depth: 0,
    };
    p.skip_newlines();
    let e = p.expr();
    p.skip_newlines();
    if !p.at(&TokenKind::Eof) {
        p.expected("the end of the expression");
    }
    (e, p.errors)
}

const MAX_DEPTH: u32 = 100;

struct Parser<'a> {
    text: &'a str,
    toks: Vec<Token>,
    pos: usize,
    errors: Vec<Diagnostic>,
    next_id: u32,
    recovering: bool,
    /// How many of `errors` came from the lexer; they are first in the list.
    lex_errors: usize,
    /// Token position where a missing `}` was last reported, so that each
    /// enclosing block does not report it again.
    unclosed_at: Option<usize>,
    depth: u32,
}

/// The spelling of a keyword or punctuation token.
pub fn token_text(kind: &TokenKind) -> &'static str {
    use TokenKind::*;
    match kind {
        And => "and",
        Assert => "assert",
        Break => "break",
        Continue => "continue",
        Else => "else",
        Enum => "enum",
        False => "false",
        Fn => "fn",
        For => "for",
        If => "if",
        In => "in",
        Let => "let",
        Match => "match",
        Not => "not",
        Or => "or",
        Pub => "pub",
        Return => "return",
        Struct => "struct",
        Test => "test",
        True => "true",
        Use => "use",
        Var => "var",
        While => "while",
        LParen => "(",
        RParen => ")",
        LBracket => "[",
        RBracket => "]",
        LBrace => "{",
        RBrace => "}",
        Comma => ",",
        Dot => ".",
        DotDot => "..",
        DotDotEq => "..=",
        Colon => ":",
        Semi => ";",
        Question => "?",
        Arrow => "->",
        FatArrow => "=>",
        Underscore => "_",
        Eq => "=",
        EqEq => "==",
        NotEq => "!=",
        Lt => "<",
        LtEq => "<=",
        Gt => ">",
        GtEq => ">=",
        Plus => "+",
        Minus => "-",
        Star => "*",
        Slash => "/",
        Percent => "%",
        PlusEq => "+=",
        MinusEq => "-=",
        StarEq => "*=",
        SlashEq => "/=",
        PercentEq => "%=",
        Amp => "&",
        Pipe => "|",
        Caret => "^",
        Tilde => "~",
        Shl => "<<",
        Shr => ">>",
        Lower(_) | Upper(_) | Int(_) | Float(_) | Char(_) | Str(_) | Newline | Eof | Error => "",
    }
}

fn is_keyword(kind: &TokenKind) -> bool {
    lexer::keyword(token_text(kind)).is_some()
}

fn describe(kind: &TokenKind) -> String {
    use TokenKind::*;
    match kind {
        Lower(n) | Upper(n) => format!("`{n}`"),
        Int(_) | Float(_) => "a number".to_string(),
        Char(_) => "a character".to_string(),
        Str(_) => "a string".to_string(),
        Newline => "the end of the line".to_string(),
        Eof => "the end of the file".to_string(),
        Error => "an invalid token".to_string(),
        other => format!("`{}`", token_text(other)),
    }
}

use crate::lexer::starts_statement_only;

impl<'a> Parser<'a> {
    // ----- token access -------------------------------------------------

    fn peek(&self) -> &TokenKind {
        &self.toks[self.pos].kind
    }

    fn peek_at(&self, n: usize) -> &TokenKind {
        let i = (self.pos + n).min(self.toks.len() - 1);
        &self.toks[i].kind
    }

    fn span(&self) -> Span {
        self.toks[self.pos].span
    }

    fn prev_span(&self) -> Span {
        if self.pos == 0 {
            self.toks[0].span.start_point()
        } else {
            self.toks[self.pos - 1].span
        }
    }

    fn at(&self, kind: &TokenKind) -> bool {
        std::mem::discriminant(self.peek()) == std::mem::discriminant(kind)
    }

    fn bump(&mut self) -> Token {
        let t = self.toks[self.pos].clone();
        if self.pos + 1 < self.toks.len() {
            self.pos += 1;
        }
        t
    }

    fn eat(&mut self, kind: &TokenKind) -> bool {
        if self.at(kind) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn skip_newlines(&mut self) {
        while self.at(&TokenKind::Newline) {
            self.bump();
        }
    }

    fn id(&mut self) -> NodeId {
        self.next_id += 1;
        NodeId(self.next_id - 1)
    }

    /// True if a line break separates the previous token from the current one.
    fn on_new_line(&self) -> bool {
        let lo = self.prev_span().hi as usize;
        let hi = self.span().lo as usize;
        self.text.get(lo..hi).is_some_and(|s| s.contains('\n'))
    }

    // ----- errors ---------------------------------------------------------

    /// Reports an error and starts recovering. Nothing is reported at an
    /// invalid token: the lexer has already explained that one.
    fn err(&mut self, d: Diagnostic) {
        if !self.recovering && !self.at(&TokenKind::Error) {
            self.errors.push(d);
        }
        self.recovering = true;
    }

    /// Reports an error the parser can carry on from without skipping input.
    fn soft(&mut self, d: Diagnostic) {
        if !self.recovering && !self.at(&TokenKind::Error) {
            self.errors.push(d);
        }
    }

    /// Where to point for "expected X": at the current token, or just after
    /// the previous one when the current token is a line or file end.
    fn here(&self) -> Span {
        match self.peek() {
            TokenKind::Newline | TokenKind::Eof => self.prev_span().end_point(),
            _ => self.span(),
        }
    }

    fn expected(&mut self, what: &str) {
        let found = describe(self.peek());
        let d = Diagnostic::error(self.here(), format!("expected {what}, found {found}"))
            .label(format!("expected {what}"));
        self.err(d);
    }

    fn enter(&mut self) -> bool {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            let d = Diagnostic::error(self.span(), "this code is nested too deeply")
                .label("more than 100 levels of nesting")
                .help("split the expression into several statements or functions");
            self.err(d);
            self.skip_nested();
            return false;
        }
        true
    }

    /// Skips the rest of an expression, type or pattern that is nested too
    /// deeply, up to the bracket or line end that closes the level above.
    fn skip_nested(&mut self) {
        loop {
            match self.peek() {
                TokenKind::Eof
                | TokenKind::Newline
                | TokenKind::Comma
                | TokenKind::RParen
                | TokenKind::RBracket
                | TokenKind::RBrace => break,
                TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace => self.skip_balanced(),
                _ => {
                    self.bump();
                }
            }
        }
    }

    fn leave(&mut self) {
        self.depth -= 1;
    }

    /// Skips one bracketed group; the cursor is at its opener.
    fn skip_balanced(&mut self) {
        let mut depth = 0usize;
        loop {
            match self.peek() {
                TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace => depth += 1,
                TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        self.bump();
                        return;
                    }
                }
                TokenKind::Eof => return,
                _ => {}
            }
            self.bump();
        }
    }

    /// Skips to the end of the current statement: a newline, or the `}` that
    /// closes the enclosing block. Ends recovery.
    fn sync_stmt(&mut self) {
        loop {
            match self.peek() {
                TokenKind::Newline | TokenKind::RBrace | TokenKind::Eof => break,
                TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace => self.skip_balanced(),
                _ => {
                    self.bump();
                }
            }
        }
        self.recovering = false;
    }

    /// Skips to the next `,` or to `close` in a bracketed list. Ends recovery.
    fn sync_in_list(&mut self, close: &TokenKind) {
        loop {
            if self.at(close) || starts_statement_only(self.peek()) {
                break;
            }
            match self.peek() {
                TokenKind::Comma | TokenKind::Newline | TokenKind::RBrace | TokenKind::Eof => break,
                TokenKind::RParen | TokenKind::RBracket => break,
                TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace => self.skip_balanced(),
                _ => {
                    self.bump();
                }
            }
        }
        self.recovering = false;
    }

    /// Skips to the start of the next item. Ends recovery.
    fn sync_item(&mut self) {
        loop {
            match self.peek() {
                TokenKind::Eof => break,
                TokenKind::Newline => {
                    self.bump();
                    use TokenKind::*;
                    if matches!(
                        self.peek(),
                        Fn | Pub | Struct | Enum | Use | Test | Let | Var | Eof
                    ) {
                        break;
                    }
                    // A keyword borrowed from another language starts an item
                    // too, and deserves its own message.
                    if matches!(self.peek(), Lower(word) if foreign_item_keyword(word)) {
                        break;
                    }
                }
                TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace => self.skip_balanced(),
                _ => {
                    self.bump();
                }
            }
        }
        self.recovering = false;
    }

    // ----- names ----------------------------------------------------------

    fn ident(&mut self) -> Ident {
        let t = self.bump();
        let name = match t.kind {
            TokenKind::Lower(n) | TokenKind::Upper(n) => n,
            other => token_text(&other).to_string(),
        };
        Ident { name, span: t.span }
    }

    /// Expects a lower-case name. `what` completes "expected ...".
    fn lower_ident(&mut self, what: &str) -> Option<Ident> {
        match self.peek() {
            TokenKind::Lower(_) => Some(self.ident()),
            TokenKind::Upper(n) => {
                let lower = lower_first(n);
                let d = Diagnostic::error(self.span(), format!("expected {what}, found `{n}`"))
                    .label("this name starts with an upper-case letter")
                    .note("upper-case names are for types and enum variants")
                    .help(format!("rename it to `{lower}`"));
                self.soft(d);
                Some(self.ident())
            }
            k if is_keyword(k) => {
                let word = token_text(k);
                let d = Diagnostic::error(
                    self.span(),
                    format!("expected {what}, found keyword `{word}`"),
                )
                .label("keywords cannot be used as names")
                .help(format!("pick another name, for example `{word}_`"));
                self.err(d);
                None
            }
            _ => {
                self.expected(what);
                None
            }
        }
    }

    fn upper_ident(&mut self, what: &str) -> Option<Ident> {
        match self.peek() {
            TokenKind::Upper(_) => Some(self.ident()),
            TokenKind::Lower(n) => {
                let upper = upper_first(n);
                let d = Diagnostic::error(self.span(), format!("expected {what}, found `{n}`"))
                    .label("this name starts with a lower-case letter")
                    .note("types and enum variants start with an upper-case letter")
                    .help(format!("rename it to `{upper}`"));
                self.soft(d);
                Some(self.ident())
            }
            _ => {
                self.expected(what);
                None
            }
        }
    }

    // ----- lists ----------------------------------------------------------

    /// Parses `open item { "," item } [ "," ] close` with the cursor at the
    /// opener. Returns the items and the span of the closer (or of the last
    /// token read, if the closer is missing).
    fn delimited<T>(
        &mut self,
        close: TokenKind,
        mut item: impl FnMut(&mut Self) -> Option<T>,
    ) -> (Vec<T>, Span) {
        let open = self.bump();
        let mut items = Vec::new();
        loop {
            if self.at(&close) {
                break;
            }
            let before = self.pos;
            let unclosed = matches!(
                self.peek(),
                TokenKind::Eof
                    | TokenKind::Newline
                    | TokenKind::RBrace
                    | TokenKind::RParen
                    | TokenKind::RBracket
            ) || starts_statement_only(self.peek());
            if unclosed {
                self.unclosed(&open, &close);
                return (items, self.prev_span());
            }
            if let Some(x) = item(self) {
                items.push(x);
            }
            let item_failed = self.recovering;
            if self.recovering {
                self.sync_in_list(&close);
            }
            if self.eat(&TokenKind::Comma) || self.at(&close) {
                continue;
            }
            let next_is_closer_or_end = matches!(
                self.peek(),
                TokenKind::Eof
                    | TokenKind::Newline
                    | TokenKind::RBrace
                    | TokenKind::RParen
                    | TokenKind::RBracket
            ) || starts_statement_only(self.peek());
            if next_is_closer_or_end || self.on_new_line() {
                if item_failed {
                    // `f(1 +` at the end of a line: the unfinished element
                    // was reported, and the missing bracket is part of the
                    // same unfinished line.
                    self.recovering = true;
                } else {
                    self.unclosed(&open, &close);
                }
                return (items, self.prev_span());
            }
            let found = describe(self.peek());
            let close_text = token_text(&close);
            let d = Diagnostic::error(
                self.prev_span().end_point(),
                format!("expected `,` or `{close_text}`, found {found}"),
            )
            .label("a `,` is missing here");
            self.soft(d);
            if self.pos == before {
                self.bump();
            }
        }
        let close_span = self.bump().span;
        (items, close_span)
    }

    fn unclosed(&mut self, open: &Token, close: &TokenKind) {
        let open_text = token_text(&open.kind);
        let close_text = token_text(close);
        let d = Diagnostic::error(open.span, format!("this `{open_text}` is never closed"))
            .label(format!("the matching `{close_text}` is missing"))
            .note_at(
                self.here(),
                format!("a `{close_text}` was expected by here"),
            );
        // If the lexer already reported something inside the brackets (an
        // unclosed string, say), the missing bracket is a consequence of it.
        let end = self.here().lo;
        let explained = self.errors[..self.lex_errors]
            .iter()
            .any(|e| e.span.lo >= open.span.lo && e.span.lo <= end);
        if explained {
            self.recovering = true;
        } else {
            self.err(d);
        }
    }

    // ----- items ----------------------------------------------------------

    fn module(&mut self) -> Vec<Item> {
        let mut items = Vec::new();
        loop {
            self.skip_newlines();
            if self.at(&TokenKind::Eof) {
                break;
            }
            let before = self.pos;
            if let Some(item) = self.item() {
                items.push(item);
            }
            if !self.recovering
                && self.unclosed_at != Some(self.pos)
                && !matches!(self.peek(), TokenKind::Newline | TokenKind::Eof)
            {
                self.expected("a new line after this item");
            }
            if self.recovering {
                self.sync_item();
            }
            if self.pos == before {
                self.bump();
            }
        }
        items
    }

    fn item(&mut self) -> Option<Item> {
        let start = self.span();
        let public = self.eat(&TokenKind::Pub);
        let kind = match self.peek().clone() {
            TokenKind::Fn => ItemKind::Fn(self.fn_decl(public)?),
            TokenKind::Struct => ItemKind::Struct(self.struct_decl(public)?),
            TokenKind::Enum => ItemKind::Enum(self.enum_decl(public)?),
            TokenKind::Let => ItemKind::Const(self.const_decl(public)?),
            TokenKind::Use => {
                if public {
                    let d = Diagnostic::error(start, "`use` cannot be marked `pub`")
                        .label("remove `pub`")
                        .note("imports are private to the module that writes them");
                    self.soft(d);
                }
                ItemKind::Use(self.use_decl()?)
            }
            TokenKind::Test => ItemKind::Test(self.test_decl()?),
            TokenKind::Var => {
                let d = Diagnostic::error(self.span(), "`var` is not allowed at the top level")
                    .label("top-level bindings are constants")
                    .help("declare a constant with `let`, or move the variable into a function");
                self.err(d);
                return None;
            }
            TokenKind::RBrace => {
                let d = Diagnostic::error(self.span(), "unmatched `}`")
                    .label("no block is open here")
                    .help("remove it, or check for a missing `{` above");
                self.soft(d);
                self.bump();
                return None;
            }
            TokenKind::Lower(word) => {
                let span = self.span();
                let d = match word.as_str() {
                    "func" | "function" | "def" | "fun" | "proc" => {
                        Diagnostic::error(span, format!("unknown keyword `{word}`"))
                            .label("functions are declared with `fn`")
                            .help("write `fn name(arg: Type) -> Type { ... }`")
                    }
                    "class" | "record" | "type" | "data" => {
                        Diagnostic::error(span, format!("unknown keyword `{word}`"))
                            .label("data types are declared with `struct` or `enum`")
                            .help("write `struct Name { field: Type }`")
                    }
                    "impl" => Diagnostic::error(span, "Tarn has no `impl` blocks")
                        .label("methods are declared one by one")
                        .help("write `fn Type.method(self) { ... }` at the top level"),
                    "import" | "from" | "include" | "require" => {
                        Diagnostic::error(span, format!("unknown keyword `{word}`"))
                            .label("modules are imported with `use`")
                            .help("write `use module` or `use module.{name}`")
                    }
                    "const" | "static" | "val" => {
                        Diagnostic::error(span, format!("unknown keyword `{word}`"))
                            .label("constants are declared with `let`")
                            .help("write `let name = value`")
                    }
                    "interface" | "trait" | "protocol" => {
                        Diagnostic::error(span, format!("unknown keyword `{word}`"))
                            .label("Tarn has no traits or interfaces")
                            .note("`==`, `<` and `str` already work on every type")
                    }
                    _ => Diagnostic::error(span, format!("expected an item, found `{word}`"))
                        .label("statements must be inside a function")
                        .help("items start with `fn`, `struct`, `enum`, `use`, `let` or `test`"),
                };
                self.err(d);
                return None;
            }
            other => {
                let d = Diagnostic::error(
                    self.span(),
                    format!("expected an item, found {}", describe(&other)),
                )
                .label("not the start of an item")
                .help("items start with `fn`, `struct`, `enum`, `use`, `let` or `test`");
                self.err(d);
                return None;
            }
        };
        Some(Item {
            kind,
            span: start.to(self.prev_span()),
        })
    }

    fn use_decl(&mut self) -> Option<UseDecl> {
        self.bump();
        if matches!(self.peek(), TokenKind::Str(_)) {
            let d = Diagnostic::error(self.span(), "module paths are not strings")
                .label("write the path without quotes")
                .help("for example `use util.text`");
            self.err(d);
            return None;
        }
        let mut path = vec![self.lower_ident("a module name")?];
        let mut names = None;
        while self.eat(&TokenKind::Dot) {
            match self.peek() {
                TokenKind::Lower(_) => path.push(self.ident()),
                TokenKind::LBrace => {
                    self.bump();
                    let mut list = Vec::new();
                    loop {
                        self.skip_newlines();
                        match self.peek() {
                            TokenKind::RBrace => {
                                self.bump();
                                break;
                            }
                            TokenKind::Lower(_) | TokenKind::Upper(_) => {
                                list.push(self.ident());
                                self.skip_newlines();
                                if !self.eat(&TokenKind::Comma) && !self.at(&TokenKind::RBrace) {
                                    self.expected("`,` or `}`");
                                    return None;
                                }
                            }
                            _ => {
                                self.expected("a name to import");
                                return None;
                            }
                        }
                    }
                    names = Some(list);
                    break;
                }
                TokenKind::Upper(n) => {
                    let d = Diagnostic::error(self.span(), format!("`{n}` is not a module"))
                        .label("a `use` path names a module")
                        .help(format!(
                            "to import one name write `use {}.{{{n}}}`",
                            join_path(&path)
                        ));
                    self.err(d);
                    return None;
                }
                _ => {
                    self.expected("a module name or `{`");
                    return None;
                }
            }
        }
        Some(UseDecl { path, names })
    }

    fn type_params(&mut self) -> Vec<Ident> {
        let (params, _) = self.delimited(TokenKind::RBracket, |p| {
            p.upper_ident("a type parameter name")
        });
        params
    }

    fn fn_decl(&mut self, public: bool) -> Option<FnDecl> {
        self.bump();
        let mut owner = None;
        let name = match self.peek().clone() {
            TokenKind::Upper(n) => {
                let first = self.ident();
                if self.at(&TokenKind::LParen) {
                    let d = Diagnostic::error(
                        first.span,
                        "function names start with a lower-case letter",
                    )
                    .label("upper-case names are for types")
                    .help(format!("rename it to `{}`", lower_first(&n)));
                    self.soft(d);
                    first
                } else {
                    let type_params = if self.at(&TokenKind::LBracket) {
                        self.type_params()
                    } else {
                        Vec::new()
                    };
                    if self.at(&TokenKind::Lt) {
                        self.angle_bracket_params(&format!("fn {}[T].name(self)", first.name));
                        return None;
                    }
                    if !self.eat(&TokenKind::Dot) {
                        self.expected("`.` and a method name");
                        return None;
                    }
                    let name = self.lower_ident("a method name")?;
                    owner = Some(Owner {
                        name: first,
                        type_params,
                    });
                    name
                }
            }
            _ => self.lower_ident("a function name")?,
        };
        let type_params = if self.at(&TokenKind::LBracket) {
            self.type_params()
        } else {
            Vec::new()
        };
        if self.at(&TokenKind::Lt) {
            self.angle_bracket_params(&format!("fn {}[T](x: T)", name.name));
            return None;
        }
        if !self.at(&TokenKind::LParen) {
            self.expected("`(` to start the parameter list");
            return None;
        }
        let (params, params_span) = self.params();
        self.check_decl_params(&params, owner.is_some());

        let ret = if self.at(&TokenKind::Arrow) && matches!(self.peek_at(1), TokenKind::LBrace) {
            let d = Diagnostic::error(self.span(), "the return type is missing")
                .label("expected a type after `->`")
                .help("remove the `->` if the function returns nothing");
            self.soft(d);
            self.bump();
            None
        } else if self.eat(&TokenKind::Arrow) {
            Some(self.ty())
        } else if self.at(&TokenKind::Colon) {
            let d = Diagnostic::error(self.span(), "return types are written with `->`")
                .label("replace `:` with `->`");
            self.soft(d);
            self.bump();
            Some(self.ty())
        } else {
            None
        };

        let body = match self.peek() {
            TokenKind::LBrace => Some(FnBody::Block(self.block())),
            TokenKind::FatArrow if matches!(self.peek_at(1), TokenKind::LBrace) => {
                self.arrow_before_block();
                Some(FnBody::Block(self.block()))
            }
            TokenKind::FatArrow => {
                self.bump();
                Some(FnBody::Expr(Box::new(self.expr())))
            }
            TokenKind::Eq => {
                let d = Diagnostic::error(
                    self.span(),
                    "a one-expression function body starts with `=>`",
                )
                .label("replace `=` with `=>`");
                self.soft(d);
                self.bump();
                Some(FnBody::Expr(Box::new(self.expr())))
            }
            TokenKind::Newline | TokenKind::Eof => None,
            _ => {
                self.expected("`{` to start the function body");
                None
            }
        };
        Some(FnDecl {
            public,
            owner,
            name,
            type_params,
            params,
            params_span,
            ret,
            body,
        })
    }

    /// `=> {`: reports the `=>` and steps over it, leaving the block.
    fn arrow_before_block(&mut self) {
        let d = Diagnostic::error(
            self.span(),
            "`=>` is followed by one expression, not a block",
        )
        .label("remove this `=>`")
        .help("a body is either `=> expression` or `{ statements }`");
        self.soft(d);
        self.bump();
    }

    fn angle_bracket_params(&mut self, example: &str) {
        let d = Diagnostic::error(
            self.span(),
            "type parameters are written in square brackets",
        )
        .label("use `[` and `]`")
        .help(format!("for example `{example}`"));
        self.err(d);
    }

    /// A parameter list and its span, from `(` to `)`.
    fn params(&mut self) -> (Vec<Param>, Span) {
        let open = self.span();
        let (params, close) = self.delimited(TokenKind::RParen, |p| {
            let name = p.lower_ident("a parameter name")?;
            let ty = if p.eat(&TokenKind::Colon) {
                Some(p.ty())
            } else {
                None
            };
            Some(Param { name, ty })
        });
        (params, open.to(close))
    }

    /// In a declaration every parameter has a type, except a leading `self`
    /// in a method.
    fn check_decl_params(&mut self, params: &[Param], has_owner: bool) {
        for (i, p) in params.iter().enumerate() {
            if p.ty.is_some() {
                continue;
            }
            let d = if p.name.name != "self" {
                Diagnostic::error(
                    p.name.span,
                    format!("parameter `{}` needs a type", p.name.name),
                )
                .label("no type given")
                .help(format!("write `{}: Type`", p.name.name))
            } else if !has_owner {
                Diagnostic::error(p.name.span, "`self` is only available in methods")
                    .label("this function belongs to no type")
                    .help("declare a method as `fn Type.name(self)`")
            } else if i != 0 {
                Diagnostic::error(p.name.span, "`self` must be the first parameter")
                    .label("move it to the front")
            } else {
                continue;
            };
            self.soft(d);
        }
    }

    fn struct_decl(&mut self, public: bool) -> Option<StructDecl> {
        self.bump();
        let name = self.upper_ident("a struct name")?;
        let type_params = if self.at(&TokenKind::LBracket) {
            self.type_params()
        } else {
            Vec::new()
        };
        if !self.at(&TokenKind::LBrace) {
            self.expected("`{` to start the fields");
            return None;
        }
        let open = self.bump();
        let mut fields = Vec::new();
        let close = loop {
            self.skip_newlines();
            if self.at(&TokenKind::RBrace) {
                break self.bump().span;
            }
            if self.at(&TokenKind::Eof) || self.starts_item_in_body() {
                self.unclosed(&open, &TokenKind::RBrace);
                break self.prev_span();
            }
            let before = self.pos;
            if let Some(f) = self.field_decl() {
                fields.push(f);
            }
            self.end_member("field");
            if self.pos == before {
                self.bump();
            }
        };
        Some(StructDecl {
            public,
            name,
            type_params,
            fields,
            close,
        })
    }

    /// True at a token that can only begin a new top-level item, which inside
    /// a struct or enum body means the body was never closed.
    fn starts_item_in_body(&self) -> bool {
        matches!(
            self.peek(),
            TokenKind::Fn | TokenKind::Struct | TokenKind::Enum | TokenKind::Use | TokenKind::Test
        )
    }

    /// After a struct field or enum variant: accepts `,`, a newline or the
    /// closing brace, and recovers from anything else.
    fn end_member(&mut self, what: &str) {
        if !self.recovering
            && !matches!(
                self.peek(),
                TokenKind::Comma | TokenKind::Newline | TokenKind::RBrace | TokenKind::Eof
            )
        {
            self.expected(&format!("a new line or `,` after the {what}"));
        }
        if self.recovering {
            loop {
                match self.peek() {
                    TokenKind::Comma | TokenKind::Newline | TokenKind::RBrace | TokenKind::Eof => {
                        break;
                    }
                    TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace => {
                        self.skip_balanced()
                    }
                    _ => {
                        self.bump();
                    }
                }
            }
            self.recovering = false;
        }
        self.eat(&TokenKind::Comma);
    }

    fn field_decl(&mut self) -> Option<FieldDecl> {
        let start = self.span();
        let public = self.eat(&TokenKind::Pub);
        let mutable = self.eat(&TokenKind::Var);
        if self.at(&TokenKind::Pub) {
            let d =
                Diagnostic::error(self.span(), "`pub` goes before `var`").label("write `pub var`");
            self.soft(d);
            self.bump();
        }
        if self.at(&TokenKind::Let) {
            let d = Diagnostic::error(self.span(), "fields are declared without `let`")
                .label("remove `let`")
                .note("fields are immutable unless marked `var`");
            self.soft(d);
            self.bump();
        }
        let name = self.lower_ident("a field name")?;
        if !self.eat(&TokenKind::Colon) {
            let d = Diagnostic::error(self.here(), format!("field `{}` needs a type", name.name))
                .label("expected `: Type`")
                .help(format!("write `{}: Type`", name.name));
            self.err(d);
            return None;
        }
        let ty = self.ty();
        if self.at(&TokenKind::Eq) {
            let d = Diagnostic::error(self.span(), "fields cannot have default values")
                .label("remove the `= ...`")
                .help("give the value where the struct is constructed, or write a constructor function");
            self.err(d);
        }
        Some(FieldDecl {
            public,
            mutable,
            name,
            ty,
            span: start.to(self.prev_span()),
        })
    }

    fn enum_decl(&mut self, public: bool) -> Option<EnumDecl> {
        self.bump();
        let name = self.upper_ident("an enum name")?;
        let type_params = if self.at(&TokenKind::LBracket) {
            self.type_params()
        } else {
            Vec::new()
        };
        if !self.at(&TokenKind::LBrace) {
            self.expected("`{` to start the variants");
            return None;
        }
        let open = self.bump();
        let mut variants = Vec::new();
        let close = loop {
            self.skip_newlines();
            if self.at(&TokenKind::RBrace) {
                break self.bump().span;
            }
            if self.at(&TokenKind::Eof) || self.starts_item_in_body() {
                self.unclosed(&open, &TokenKind::RBrace);
                break self.prev_span();
            }
            let before = self.pos;
            if let Some(v) = self.variant_decl() {
                variants.push(v);
            }
            self.end_member("variant");
            if self.pos == before {
                self.bump();
            }
        };
        Some(EnumDecl {
            public,
            name,
            type_params,
            variants,
            close,
        })
    }

    fn variant_decl(&mut self) -> Option<VariantDecl> {
        let start = self.span();
        if self.at(&TokenKind::Pipe) {
            let d = Diagnostic::error(self.span(), "variants are not separated by `|`")
                .label("remove the `|`")
                .help("write one variant per line");
            self.soft(d);
            self.bump();
        }
        let name = self.upper_ident("a variant name")?;
        let mut fields = Vec::new();
        if self.at(&TokenKind::LParen) {
            let (f, _) = self.delimited(TokenKind::RParen, |p| {
                let name = if matches!(p.peek(), TokenKind::Lower(_))
                    && matches!(p.peek_at(1), TokenKind::Colon)
                {
                    let n = p.ident();
                    p.bump();
                    Some(n)
                } else {
                    None
                };
                Some(VariantField { name, ty: p.ty() })
            });
            fields = f;
        } else if self.at(&TokenKind::LBrace) {
            let d = Diagnostic::error(self.span(), "variant fields are written in parentheses")
                .label("use `(` and `)` here")
                .help(format!("for example `{}(name: Type)`", name.name));
            self.err(d);
            self.skip_balanced();
        }
        let span = start.to(self.prev_span());
        if self.at(&TokenKind::Eq) {
            let d = Diagnostic::error(self.span(), "enum variants cannot have values")
                .label("remove the `= ...`")
                .help("a variant is a name, with fields if it carries data: `Rgb(Int, Int, Int)`");
            self.err(d);
        }
        Some(VariantDecl { name, fields, span })
    }

    fn const_decl(&mut self, public: bool) -> Option<ConstDecl> {
        self.bump();
        let name = self.lower_ident("a constant name")?;
        let ty = if self.eat(&TokenKind::Colon) {
            Some(self.ty())
        } else {
            None
        };
        if !self.eat(&TokenKind::Eq) {
            self.expected("`=` and a value");
            return None;
        }
        let value = self.expr();
        Some(ConstDecl {
            public,
            name,
            ty,
            value,
        })
    }

    fn test_decl(&mut self) -> Option<TestDecl> {
        self.bump();
        let TokenKind::Str(parts) = self.peek().clone() else {
            let d = Diagnostic::error(self.here(), "a test needs a description")
                .label("expected a string")
                .help("write `test \"what it checks\" { ... }`");
            self.err(d);
            return None;
        };
        let name_span = self.bump().span;
        let (raw_name, name) = match parts.as_slice() {
            [] => (String::new(), String::new()),
            [StrTok::Lit { raw, value, .. }] => {
                (raw.clone(), String::from_utf8_lossy(value).into_owned())
            }
            [StrTok::Raw { .. }] => {
                let d = Diagnostic::error(
                    name_span,
                    "a test description is written with double quotes",
                )
                .label("this is a raw string")
                .help("write `test \"what it checks\" { ... }`");
                self.soft(d);
                (String::new(), String::new())
            }
            _ => {
                let d = Diagnostic::error(name_span, "a test description cannot contain `{...}`")
                    .label("plain text expected")
                    .help("write `\\{` for a literal brace");
                self.soft(d);
                (String::new(), String::new())
            }
        };
        if !self.at(&TokenKind::LBrace) {
            self.expected("`{` to start the test body");
            return None;
        }
        let body = self.block();
        Some(TestDecl {
            raw_name,
            name,
            name_span,
            body,
        })
    }

    // ----- types ------------------------------------------------------------

    fn ty(&mut self) -> TypeExpr {
        let start = self.span();
        if !self.enter() {
            self.leave();
            return TypeExpr {
                kind: TypeKind::Error,
                span: start,
            };
        }
        let mut t = self.base_type();
        while self.at(&TokenKind::Question) && !self.on_new_line() {
            let q = self.bump().span;
            t = TypeExpr {
                kind: TypeKind::Option(Box::new(t)),
                span: start.to(q),
            };
        }
        self.leave();
        t
    }

    fn base_type(&mut self) -> TypeExpr {
        let start = self.span();
        match self.peek().clone() {
            TokenKind::Upper(_) => self.named_type(Vec::new(), start),
            TokenKind::Lower(word) => {
                if matches!(self.peek_at(1), TokenKind::Dot) {
                    let mut path = Vec::new();
                    while matches!(self.peek(), TokenKind::Lower(_))
                        && matches!(self.peek_at(1), TokenKind::Dot)
                    {
                        path.push(self.ident());
                        self.bump();
                    }
                    if !matches!(self.peek(), TokenKind::Upper(_)) {
                        self.expected("a type name");
                        return TypeExpr {
                            kind: TypeKind::Error,
                            span: start.to(self.prev_span()),
                        };
                    }
                    return self.named_type(path, start);
                }
                let d = Diagnostic::error(start, format!("expected a type, found `{word}`"))
                    .label("types start with an upper-case letter");
                let d = match type_hint(&word) {
                    Some(hint) => d.help(format!("did you mean `{hint}`?")),
                    None => d.help(format!("did you mean `{}`?", upper_first(&word))),
                };
                self.soft(d);
                self.bump();
                TypeExpr {
                    kind: TypeKind::Error,
                    span: start,
                }
            }
            TokenKind::LParen => {
                let (items, close) = self.delimited(TokenKind::RParen, |p| Some(p.ty()));
                let span = start.to(close);
                if items.len() == 1 {
                    // `(T)` is just `T`.
                    let mut only = items.into_iter().next().expect("one item");
                    only.span = span;
                    only
                } else {
                    TypeExpr {
                        kind: TypeKind::Tuple(items),
                        span,
                    }
                }
            }
            TokenKind::Fn => {
                self.bump();
                if !self.at(&TokenKind::LParen) {
                    self.expected("`(` after `fn` in a function type");
                    return TypeExpr {
                        kind: TypeKind::Error,
                        span: start,
                    };
                }
                let (params, _) = self.delimited(TokenKind::RParen, |p| Some(p.ty()));
                let ret = if self.eat(&TokenKind::Arrow) {
                    Some(Box::new(self.ty()))
                } else {
                    None
                };
                TypeExpr {
                    kind: TypeKind::Fn { params, ret },
                    span: start.to(self.prev_span()),
                }
            }
            TokenKind::LBracket => {
                let d = Diagnostic::error(start, "expected a type, found `[`")
                    .label("list types are written `List[T]`")
                    .help("for example `List[Int]` or `Map[Str, Int]`");
                self.err(d);
                TypeExpr {
                    kind: TypeKind::Error,
                    span: start,
                }
            }
            _ => {
                self.expected("a type");
                TypeExpr {
                    kind: TypeKind::Error,
                    span: self.here(),
                }
            }
        }
    }

    fn named_type(&mut self, path: Vec<Ident>, start: Span) -> TypeExpr {
        let name = self.ident();
        let mut args = Vec::new();
        if self.at(&TokenKind::LBracket) {
            args = self.delimited(TokenKind::RBracket, |p| Some(p.ty())).0;
        } else if self.at(&TokenKind::Lt) && matches!(self.peek_at(1), TokenKind::Upper(_)) {
            let d = Diagnostic::error(self.span(), "type arguments are written in square brackets")
                .label("use `[` and `]`")
                .help(format!("for example `{}[Int]`", name.name));
            self.err(d);
        }
        TypeExpr {
            kind: TypeKind::Named { path, name, args },
            span: start.to(self.prev_span()),
        }
    }

    // ----- blocks and statements ----------------------------------------------

    /// Parses a block; the cursor must be at `{`.
    fn block(&mut self) -> Block {
        let open = self.bump();
        let mut stmts = Vec::new();
        if !self.enter() {
            self.leave();
            return Block {
                stmts,
                span: open.span,
            };
        }
        let close = loop {
            self.skip_newlines();
            if self.at(&TokenKind::RBrace) {
                break self.bump().span;
            }
            if self.starts_item_in_block() && self.indented() {
                // Indented like the statements around it: this is meant to
                // be inside the block, which is not allowed. Parse it anyway,
                // so that its body does not produce errors of its own.
                let d = if self.at(&TokenKind::Fn) {
                    Diagnostic::error(
                        self.span(),
                        "functions cannot be declared inside a function",
                    )
                    .label("a named function must be at the top level")
                    .help("move it out, or bind a lambda: `let name = fn(x) => ...`")
                } else {
                    let word = token_text(self.peek());
                    Diagnostic::error(
                        self.span(),
                        format!("`{word}` cannot be used inside a function"),
                    )
                    .label("this declaration must be at the top level")
                    .help("move it out of the function")
                };
                self.soft(d);
                let before = self.pos;
                let _ = self.item();
                if self.recovering {
                    self.sync_stmt();
                }
                if self.pos == before {
                    self.bump();
                }
                continue;
            }
            if self.at(&TokenKind::Eof) || self.starts_item_in_block() {
                if self.unclosed_at != Some(self.pos) {
                    self.unclosed_at = Some(self.pos);
                    let d = Diagnostic::error(open.span, "this `{` is never closed")
                        .label("the matching `}` is missing");
                    let d = if self.at(&TokenKind::Eof) {
                        d.note_at(self.here(), "the file ends here")
                    } else {
                        d.note_at(
                            self.span(),
                            "a new item starts here, so the block should end before it",
                        )
                    };
                    // Reported even while recovering: it explains everything
                    // that follows.
                    self.errors.push(d);
                }
                self.recovering = false;
                break self.prev_span();
            }
            let before = self.pos;
            stmts.push(self.stmt());
            if !self.recovering
                && self.unclosed_at != Some(self.pos)
                && !matches!(
                    self.peek(),
                    TokenKind::Newline | TokenKind::RBrace | TokenKind::Eof
                )
            {
                let d = self.stray_token();
                self.err(d);
            }
            if self.recovering {
                self.sync_stmt();
            }
            if self.pos == before {
                self.bump();
            }
        };
        self.leave();
        Block {
            stmts,
            span: open.span.to(close),
        }
    }

    /// True at a token that begins a top-level item and cannot begin a
    /// statement, which means the enclosing block was never closed.
    fn starts_item_in_block(&self) -> bool {
        match self.peek() {
            TokenKind::Struct
            | TokenKind::Enum
            | TokenKind::Use
            | TokenKind::Pub
            | TokenKind::Test => true,
            // `fn name(` declares a function; `fn(` is a lambda.
            TokenKind::Fn => {
                matches!(self.peek_at(1), TokenKind::Lower(_) | TokenKind::Upper(_))
                    && self.on_new_line_or_first()
            }
            _ => false,
        }
    }

    /// The error for a token that follows a complete statement on the same
    /// line. A few such tokens are habits from other languages and get a
    /// message of their own.
    fn stray_token(&self) -> Diagnostic {
        let prev = &self.toks[self.pos.saturating_sub(1)].kind;
        match self.peek() {
            TokenKind::FatArrow if matches!(prev, TokenKind::RParen | TokenKind::Lower(_)) => {
                Diagnostic::error(self.span(), "a lambda starts with `fn`")
                    .label("`=>` cannot follow an expression")
                    .help("write `fn(x) => ...`")
            }
            TokenKind::DotDot | TokenKind::DotDotEq => {
                Diagnostic::error(self.span(), "ranges are only allowed in `for` loops")
                    .label("a range is not a value")
                    .help("write `for i in a..b { ... }`")
            }
            k if matches!(prev, TokenKind::Question) && starts_expr(k) => {
                Diagnostic::error(self.prev_span(), "Tarn has no `? :` operator")
                    .label("`?` passes an error up to the caller; it does not choose")
                    .help("write `if cond { a } else { b }`")
            }
            k => {
                let found = describe(k);
                Diagnostic::error(self.span(), format!("expected a new line, found {found}"))
                    .label("a statement ends at the end of its line")
                    .help("start a new line here")
            }
        }
    }

    /// True if the current token is the first on its line and is indented.
    fn indented(&self) -> bool {
        let lo = self.span().lo as usize;
        let line_start = self.text[..lo].rfind('\n').map_or(0, |i| i + 1);
        let before = &self.text[line_start..lo];
        !before.is_empty() && before.chars().all(|c| c == ' ' || c == '\t')
    }

    fn on_new_line_or_first(&self) -> bool {
        self.pos == 0 || self.on_new_line()
    }

    /// Expects a block after `after` (for the error message).
    fn expect_block(&mut self, after: &str) -> Block {
        if self.at(&TokenKind::LBrace) {
            return self.block();
        }
        let found = describe(self.peek());
        let d = Diagnostic::error(
            self.here(),
            format!("expected `{{` after {after}, found {found}"),
        )
        .label("a block starts with `{`")
        .help("blocks always need braces, even for one statement");
        self.err(d);
        Block {
            stmts: Vec::new(),
            span: self.here(),
        }
    }

    fn stmt(&mut self) -> Stmt {
        let start = self.span();
        let kind = match self.peek() {
            TokenKind::Let => self.let_stmt(),
            TokenKind::Var => self.var_stmt(),
            TokenKind::Lower(word)
                if word == "loop" && matches!(self.peek_at(1), TokenKind::LBrace) =>
            {
                let d = Diagnostic::error(self.span(), "Tarn has no `loop` keyword")
                    .label("an endless loop is `while true`")
                    .help("write `while true { ... }` and leave it with `break` or `return`");
                self.soft(d);
                let span = self.bump().span;
                let always = self.mk(ExprKind::Bool(true), span);
                let body = self.block();
                StmtKind::While {
                    cond: Cond::Expr(always),
                    body,
                }
            }
            TokenKind::Lower(word)
                if word == "do" && matches!(self.peek_at(1), TokenKind::LBrace) =>
            {
                let d = Diagnostic::error(self.span(), "Tarn has no `do` loops")
                    .label("a loop starts with `while` or `for`")
                    .help("to run the body at least once, write `while true { ... }` and `break` at the end");
                self.err(d);
                StmtKind::Error
            }
            TokenKind::While if matches!(self.peek_at(1), TokenKind::LBrace) => {
                let span = self.bump().span;
                let d = Diagnostic::error(self.span(), "this `while` has no condition")
                    .label("expected a condition before `{`")
                    .help("write `while true { ... }` for an endless loop");
                self.soft(d);
                let always = self.mk(ExprKind::Bool(true), span);
                let body = self.block();
                StmtKind::While {
                    cond: Cond::Expr(always),
                    body,
                }
            }
            TokenKind::While => {
                self.bump();
                let cond = self.cond();
                let body = self.expect_block("the loop condition");
                StmtKind::While { cond, body }
            }
            TokenKind::For => self.for_stmt(),
            TokenKind::Break => {
                self.bump();
                StmtKind::Break
            }
            TokenKind::Continue => {
                self.bump();
                StmtKind::Continue
            }
            TokenKind::Return => {
                self.bump();
                if matches!(
                    self.peek(),
                    TokenKind::Newline | TokenKind::RBrace | TokenKind::Eof
                ) {
                    StmtKind::Return(None)
                } else {
                    StmtKind::Return(Some(self.expr()))
                }
            }
            TokenKind::Assert => {
                self.bump();
                let cond = self.expr();
                let message = if self.eat(&TokenKind::Comma) {
                    Some(self.expr())
                } else {
                    None
                };
                StmtKind::Assert { cond, message }
            }
            _ => self.expr_stmt(),
        };
        Stmt {
            kind,
            span: start.to(self.prev_span()),
        }
    }

    fn let_stmt(&mut self) -> StmtKind {
        self.bump();
        if matches!(self.peek(), TokenKind::Lower(n) if n == "mut")
            && matches!(self.peek_at(1), TokenKind::Lower(_))
        {
            let d = Diagnostic::error(self.span(), "Tarn has no `mut`")
                .label("a binding that changes is declared with `var`")
                .help("write `var name = value`");
            self.soft(d);
            self.bump();
        }
        let pat = self.pattern();
        let ty = if self.eat(&TokenKind::Colon) {
            Some(self.ty())
        } else {
            None
        };
        if !self.eat(&TokenKind::Eq) {
            let d = Diagnostic::error(self.here(), "a `let` binding needs a value")
                .label("expected `= value`")
                .help("Tarn has no uninitialised variables; give a starting value");
            self.err(d);
            return StmtKind::Error;
        }
        let value = self.expr();
        let else_block = if self.eat(&TokenKind::Else) {
            Some(self.expect_block("`else`"))
        } else {
            None
        };
        StmtKind::Let {
            pat,
            ty,
            value,
            else_block,
        }
    }

    fn var_stmt(&mut self) -> StmtKind {
        self.bump();
        let Some(name) = self.lower_ident("a variable name") else {
            return StmtKind::Error;
        };
        let ty = if self.eat(&TokenKind::Colon) {
            Some(self.ty())
        } else {
            None
        };
        if !self.eat(&TokenKind::Eq) {
            let d = Diagnostic::error(self.here(), "a `var` binding needs a value")
                .label("expected `= value`")
                .help("Tarn has no uninitialised variables; give a starting value");
            self.err(d);
            return StmtKind::Error;
        }
        let value = self.expr();
        StmtKind::Var { name, ty, value }
    }

    fn for_stmt(&mut self) -> StmtKind {
        self.bump();
        let pat = self.pattern();
        if !self.eat(&TokenKind::In) {
            let d = Diagnostic::error(
                self.here(),
                format!("expected `in`, found {}", describe(self.peek())),
            )
            .label("expected `in`")
            .help("a loop is written `for item in list { ... }` or `for i in 0..n { ... }`");
            self.err(d);
            return StmtKind::Error;
        }
        let iter = self.expr();
        let range = if self.at(&TokenKind::DotDot) || self.at(&TokenKind::DotDotEq) {
            let inclusive = self.bump().kind == TokenKind::DotDotEq;
            if self.at(&TokenKind::Dot) {
                let d =
                    Diagnostic::error(self.prev_span().to(self.span()), "`...` is not an operator")
                        .label("use `..` or `..=`")
                        .help("`a..b` stops before `b`; `a..=b` includes it");
                self.soft(d);
                self.bump();
            }
            Some(RangeEnd {
                inclusive,
                end: self.expr(),
            })
        } else {
            None
        };
        let body = self.expect_block("the loop header");
        StmtKind::For {
            pat,
            iter,
            range,
            body,
        }
    }

    fn expr_stmt(&mut self) -> StmtKind {
        let target = self.expr();
        let op = match self.peek() {
            TokenKind::Eq => None,
            TokenKind::PlusEq => Some(BinOp::Add),
            TokenKind::MinusEq => Some(BinOp::Sub),
            TokenKind::StarEq => Some(BinOp::Mul),
            TokenKind::SlashEq => Some(BinOp::Div),
            TokenKind::PercentEq => Some(BinOp::Rem),
            TokenKind::Colon if matches!(target.kind, ExprKind::Name(_)) => {
                let d = Diagnostic::error(target.span, "a new binding starts with `let` or `var`")
                    .label("this name is not declared")
                    .help("write `let name: Type = value`");
                self.err(d);
                return StmtKind::Expr(target);
            }
            _ => return StmtKind::Expr(target),
        };
        let op_span = self.bump().span;
        if !is_place(&target) && !matches!(target.kind, ExprKind::Error) {
            let d = Diagnostic::error(target.span, "cannot assign to this expression")
                .label("not a variable, field or element")
                .note_at(op_span, "assignment happens here");
            self.soft(d);
        }
        let value = self.expr();
        StmtKind::Assign { target, op, value }
    }

    fn cond(&mut self) -> Cond {
        if self.eat(&TokenKind::Let) {
            let pat = self.pattern();
            if !self.eat(&TokenKind::Eq) {
                self.expected("`=` after the pattern");
            }
            let value = self.expr();
            return Cond::Let { pat, value };
        }
        let e = self.expr();
        if self.at(&TokenKind::Eq) {
            let d = Diagnostic::error(self.span(), "`=` assigns; it does not compare")
                .label("use `==` to compare")
                .help("replace `=` with `==`");
            self.soft(d);
            self.bump();
            let rhs = self.expr();
            let span = e.span.to(rhs.span);
            let id = self.id();
            let kind = ExprKind::Binary {
                op: BinOp::Eq,
                lhs: Box::new(e),
                rhs: Box::new(rhs),
            };
            return Cond::Expr(Expr { id, kind, span });
        }
        Cond::Expr(e)
    }

    // ----- expressions ----------------------------------------------------------

    fn mk(&mut self, kind: ExprKind, span: Span) -> Expr {
        Expr {
            id: self.id(),
            kind,
            span,
        }
    }

    fn error_expr(&mut self) -> Expr {
        let span = self.here();
        self.mk(ExprKind::Error, span)
    }

    fn expr(&mut self) -> Expr {
        if !self.enter() {
            self.leave();
            return self.error_expr();
        }
        let e = self.or_expr();
        self.leave();
        e
    }

    fn or_expr(&mut self) -> Expr {
        let mut lhs = self.and_expr();
        while self.eat(&TokenKind::Or) {
            let rhs = self.and_expr();
            lhs = self.binary(BinOp::Or, lhs, rhs);
        }
        lhs
    }

    fn and_expr(&mut self) -> Expr {
        let mut lhs = self.not_expr();
        while self.eat(&TokenKind::And) {
            let rhs = self.not_expr();
            lhs = self.binary(BinOp::And, lhs, rhs);
        }
        lhs
    }

    fn not_expr(&mut self) -> Expr {
        if self.at(&TokenKind::Not) {
            let start = self.bump().span;
            if !self.enter() {
                self.leave();
                return self.error_expr();
            }
            let inner = self.not_expr();
            self.leave();
            let span = start.to(inner.span);
            return self.mk(
                ExprKind::Unary {
                    op: UnOp::Not,
                    expr: Box::new(inner),
                },
                span,
            );
        }
        self.compare()
    }

    fn binary(&mut self, op: BinOp, lhs: Expr, rhs: Expr) -> Expr {
        let span = lhs.span.to(rhs.span);
        self.mk(
            ExprKind::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            },
            span,
        )
    }

    fn comparison_op(&self) -> Option<BinOp> {
        Some(match self.peek() {
            TokenKind::EqEq => BinOp::Eq,
            TokenKind::NotEq => BinOp::Ne,
            TokenKind::Lt => BinOp::Lt,
            TokenKind::LtEq => BinOp::Le,
            TokenKind::Gt => BinOp::Gt,
            TokenKind::GtEq => BinOp::Ge,
            _ => return None,
        })
    }

    fn compare(&mut self) -> Expr {
        let mut lhs = self.bin_level(0);
        let Some(op) = self.comparison_op() else {
            return lhs;
        };
        self.bump();
        let rhs = self.bin_level(0);
        lhs = self.binary(op, lhs, rhs);
        while let Some(op) = self.comparison_op() {
            let d = Diagnostic::error(self.span(), "comparisons cannot be chained")
                .label("a second comparison")
                .help("join two comparisons with `and`, for example `a < b and b < c`");
            self.soft(d);
            self.bump();
            let rhs = self.bin_level(0);
            lhs = self.binary(op, lhs, rhs);
        }
        lhs
    }

    /// The left-associative operators between comparison and unary, loosest
    /// first.
    fn bin_level(&mut self, level: usize) -> Expr {
        const LEVELS: [&[(TokenKind, BinOp)]; 6] = [
            &[(TokenKind::Pipe, BinOp::BitOr)],
            &[(TokenKind::Caret, BinOp::BitXor)],
            &[(TokenKind::Amp, BinOp::BitAnd)],
            &[(TokenKind::Shl, BinOp::Shl), (TokenKind::Shr, BinOp::Shr)],
            &[
                (TokenKind::Plus, BinOp::Add),
                (TokenKind::Minus, BinOp::Sub),
            ],
            &[
                (TokenKind::Star, BinOp::Mul),
                (TokenKind::Slash, BinOp::Div),
                (TokenKind::Percent, BinOp::Rem),
            ],
        ];
        if level == LEVELS.len() {
            return self.unary();
        }
        let mut lhs = self.bin_level(level + 1);
        loop {
            let Some(&(_, op)) = LEVELS[level].iter().find(|(k, _)| self.peek() == k) else {
                return lhs;
            };
            self.bump();
            let rhs = self.bin_level(level + 1);
            lhs = self.binary(op, lhs, rhs);
        }
    }

    fn unary(&mut self) -> Expr {
        let op = match self.peek() {
            TokenKind::Minus => UnOp::Neg,
            TokenKind::Tilde => UnOp::BitNot,
            TokenKind::Not => {
                let d =
                    Diagnostic::error(self.span(), "`not` cannot be used here without parentheses")
                        .label("`not` binds more loosely than this operator")
                        .help("wrap it: `(not x)`");
                self.soft(d);
                UnOp::Not
            }
            TokenKind::Plus => {
                let d = Diagnostic::error(self.span(), "Tarn has no unary `+`")
                    .label("remove this `+`");
                self.soft(d);
                self.bump();
                return self.unary();
            }
            _ => return self.postfix(),
        };
        let start = self.bump().span;
        if !self.enter() {
            self.leave();
            return self.error_expr();
        }
        let inner = self.unary();
        self.leave();
        let span = start.to(inner.span);
        self.mk(
            ExprKind::Unary {
                op,
                expr: Box::new(inner),
            },
            span,
        )
    }

    fn postfix(&mut self) -> Expr {
        let mut e = self.primary();
        loop {
            match self.peek() {
                TokenKind::Dot => {
                    self.bump();
                    match self.peek().clone() {
                        TokenKind::Lower(_) | TokenKind::Upper(_) => {
                            let name = self.ident();
                            let span = e.span.to(name.span);
                            e = self.mk(
                                ExprKind::Field {
                                    base: Box::new(e),
                                    name,
                                },
                                span,
                            );
                        }
                        TokenKind::Int(i) => {
                            let index_span = self.bump().span;
                            let span = e.span.to(index_span);
                            let index = u32::try_from(i).unwrap_or(u32::MAX);
                            e = self.mk(
                                ExprKind::TupleField {
                                    base: Box::new(e),
                                    index,
                                    index_span,
                                },
                                span,
                            );
                        }
                        k if is_keyword(&k) => {
                            let word = token_text(&k);
                            let d =
                                Diagnostic::error(self.span(), format!("`{word}` is a keyword"))
                                    .label("cannot be used as a field or method name");
                            self.err(d);
                            return e;
                        }
                        _ => {
                            self.expected("a field or method name after `.`");
                            return e;
                        }
                    }
                }
                TokenKind::LParen => {
                    let (args, close) = self.delimited(TokenKind::RParen, |p| p.arg());
                    let span = e.span.to(close);
                    e = self.mk(
                        ExprKind::Call {
                            callee: Box::new(e),
                            args,
                        },
                        span,
                    );
                }
                TokenKind::LBracket => {
                    let open = self.bump();
                    let index = self.expr();
                    if !self.at(&TokenKind::RBracket) {
                        if self.recovering {
                            self.sync_in_list(&TokenKind::RBracket);
                        }
                        if !self.at(&TokenKind::RBracket) {
                            self.unclosed(&open, &TokenKind::RBracket);
                            return e;
                        }
                    }
                    let close = self.bump().span;
                    let span = e.span.to(close);
                    e = self.mk(
                        ExprKind::Index {
                            base: Box::new(e),
                            index: Box::new(index),
                        },
                        span,
                    );
                }
                TokenKind::Question => {
                    let q = self.bump().span;
                    let span = e.span.to(q);
                    e = self.mk(ExprKind::Try(Box::new(e)), span);
                }
                _ => return e,
            }
        }
    }

    fn arg(&mut self) -> Option<Arg> {
        let name = if matches!(self.peek(), TokenKind::Lower(_))
            && matches!(self.peek_at(1), TokenKind::Colon)
        {
            let n = self.ident();
            self.bump();
            Some(n)
        } else {
            None
        };
        Some(Arg {
            name,
            value: self.expr(),
        })
    }

    fn primary(&mut self) -> Expr {
        let start = self.span();
        match self.peek().clone() {
            TokenKind::Int(v) => {
                self.bump();
                self.mk(ExprKind::Int(v), start)
            }
            TokenKind::Float(v) => {
                self.bump();
                self.mk(ExprKind::Float(v), start)
            }
            TokenKind::Char(v) => {
                self.bump();
                self.mk(ExprKind::Char(v), start)
            }
            TokenKind::True => {
                self.bump();
                self.mk(ExprKind::Bool(true), start)
            }
            TokenKind::False => {
                self.bump();
                self.mk(ExprKind::Bool(false), start)
            }
            TokenKind::Str(parts) => {
                self.bump();
                let mut pieces = Vec::new();
                for part in parts {
                    match part {
                        StrTok::Lit { raw, value, .. } => pieces.push(StrPiece::Lit { raw, value }),
                        StrTok::Interp { tokens, .. } => {
                            pieces.push(StrPiece::Expr(self.interpolated(tokens)));
                        }
                        StrTok::Raw { text, .. } => pieces.push(StrPiece::Raw(text)),
                    }
                }
                self.mk(ExprKind::Str(pieces), start)
            }
            TokenKind::Lower(name) => {
                self.bump();
                self.mk(ExprKind::Name(name), start)
            }
            TokenKind::Upper(name) => {
                self.bump();
                let mut args = Vec::new();
                let mut span = start;
                if self.at(&TokenKind::LBracket) && !self.on_new_line() {
                    let (a, close) = self.delimited(TokenKind::RBracket, |p| Some(p.ty()));
                    args = a;
                    span = start.to(close);
                }
                if self.at(&TokenKind::LBrace)
                    && matches!(self.peek_at(1), TokenKind::Lower(_))
                    && matches!(self.peek_at(2), TokenKind::Colon)
                {
                    return self.brace_struct(name, args, span);
                }
                self.mk(ExprKind::TypeName { name, args }, span)
            }
            TokenKind::LParen => {
                let (items, close) = self.delimited(TokenKind::RParen, |p| Some(p.expr()));
                let span = start.to(close);
                match items.len() {
                    0 => self.mk(ExprKind::Unit, span),
                    1 => {
                        let inner = items.into_iter().next().expect("one item");
                        self.mk(ExprKind::Paren(Box::new(inner)), span)
                    }
                    _ => self.mk(ExprKind::Tuple(items), span),
                }
            }
            TokenKind::LBracket => self.list_or_map(),
            TokenKind::If => self.if_expr(),
            TokenKind::Match => self.match_expr(),
            TokenKind::Fn => self.lambda(),
            TokenKind::LBrace => {
                let d = Diagnostic::error(start, "expected an expression, found `{`")
                    .label("a block cannot stand here");
                let d = match self.peek_at(1) {
                    TokenKind::RBrace => {
                        d.help("an empty map is written `[:]` and an empty list `[]`")
                    }
                    TokenKind::Str(_) => {
                        d.help("map literals use square brackets: `[\"key\": value]`")
                    }
                    _ => d.help("blocks are the bodies of functions, loops, `if` and `match` arms"),
                };
                self.err(d);
                self.error_expr()
            }
            TokenKind::Pipe => {
                let d = Diagnostic::error(start, "lambdas are written with `fn`")
                    .label("`|` does not start a lambda")
                    .help("write `fn(x) => x * 2`");
                self.err(d);
                self.error_expr()
            }
            TokenKind::Else => {
                let d = Diagnostic::error(start, "`else` without an `if`")
                    .label("no `if` block ends just before this")
                    .help("`else` follows the `}` of an `if`: `if cond { ... } else { ... }`");
                self.err(d);
                self.error_expr()
            }
            TokenKind::Error => {
                // Already reported by the lexer; consume it quietly.
                self.bump();
                self.recovering = true;
                self.mk(ExprKind::Error, start)
            }
            other => {
                // When the line ended where an expression should follow
                // (`x = 1 +`), point at that spot rather than at whatever
                // comes next, which may be many lines further down.
                let d = if self.pos > 0 && (self.on_new_line() || self.at(&TokenKind::Eof)) {
                    let before = self.text
                        [self.prev_span().lo as usize..self.prev_span().hi as usize]
                        .to_string();
                    Diagnostic::error(
                        self.prev_span().end_point(),
                        format!("expected an expression after `{before}`"),
                    )
                    .label("the line ends here")
                } else {
                    let found = describe(&other);
                    Diagnostic::error(
                        self.here(),
                        format!("expected an expression, found {found}"),
                    )
                    .label("expected an expression")
                };
                self.err(d);
                self.error_expr()
            }
        }
    }

    /// `Name { field: value }`: an error, but parsed so the rest of the file
    /// can still be checked.
    fn brace_struct(&mut self, name: String, type_args: Vec<TypeExpr>, span: Span) -> Expr {
        let d = Diagnostic::error(self.span(), "struct values are built with parentheses")
            .label("use `(` and `)` instead of braces")
            .help(format!("write `{name}(field: value, ...)`"));
        self.soft(d);
        self.bump();
        let mut args = Vec::new();
        loop {
            self.skip_newlines();
            if self.at(&TokenKind::RBrace) || self.at(&TokenKind::Eof) {
                break;
            }
            let before = self.pos;
            if let Some(a) = self.arg() {
                args.push(a);
            }
            if self.recovering {
                self.sync_in_list(&TokenKind::RBrace);
            }
            self.eat(&TokenKind::Comma);
            if self.pos == before {
                self.bump();
            }
        }
        let close = self.bump().span;
        let callee = self.mk(
            ExprKind::TypeName {
                name,
                args: type_args,
            },
            span,
        );
        self.mk(
            ExprKind::Call {
                callee: Box::new(callee),
                args,
            },
            span.to(close),
        )
    }

    fn interpolated(&mut self, tokens: Vec<Token>) -> Expr {
        if tokens.len() <= 1 {
            return self.error_expr();
        }
        let saved_toks = std::mem::replace(&mut self.toks, tokens);
        let saved_pos = std::mem::replace(&mut self.pos, 0);
        let e = self.expr();
        if !self.at(&TokenKind::Eof) {
            self.expected("`}` to end the interpolated expression");
        }
        self.toks = saved_toks;
        self.pos = saved_pos;
        e
    }

    fn list_or_map(&mut self) -> Expr {
        let start = self.span();
        // `[:]` is the empty map.
        if matches!(self.peek_at(1), TokenKind::Colon)
            && matches!(self.peek_at(2), TokenKind::RBracket)
        {
            self.bump();
            self.bump();
            let close = self.bump().span;
            return self.mk(
                ExprKind::Map {
                    entries: Vec::new(),
                },
                start.to(close),
            );
        }
        let mut saw_entry = false;
        let mut saw_plain = false;
        let mut mixed: Option<Span> = None;
        let (items, close) = self.delimited(TokenKind::RBracket, |p| {
            let key = p.expr();
            if p.eat(&TokenKind::Colon) {
                if saw_plain && mixed.is_none() {
                    mixed = Some(key.span);
                }
                saw_entry = true;
                let value = p.expr();
                Some((key, Some(value)))
            } else {
                if saw_entry && mixed.is_none() {
                    mixed = Some(key.span);
                }
                saw_plain = true;
                Some((key, None))
            }
        });
        let span = start.to(close);
        if let Some(at) = mixed {
            let d = Diagnostic::error(at, "a literal is either a list or a map, not both")
                .label("this element does not match the others")
                .help("a map entry is `key: value`; a list element is a single value");
            self.soft(d);
        }
        if saw_entry {
            let mut entries = Vec::new();
            for (k, v) in items {
                let v = match v {
                    Some(v) => v,
                    None => self.mk(ExprKind::Error, k.span),
                };
                entries.push((k, v));
            }
            self.mk(ExprKind::Map { entries }, span)
        } else {
            let items = items.into_iter().map(|(k, _)| k).collect();
            self.mk(ExprKind::List { items }, span)
        }
    }

    fn if_expr(&mut self) -> Expr {
        let start = self.bump().span;
        let cond = if self.at(&TokenKind::LBrace) {
            let d = Diagnostic::error(self.span(), "this `if` has no condition")
                .label("expected a condition before `{`");
            self.soft(d);
            Cond::Expr(self.mk(ExprKind::Error, start))
        } else {
            self.cond()
        };
        let then = self.expect_block("the condition");
        let else_ = if self.eat(&TokenKind::Else) {
            if self.at(&TokenKind::If) {
                if !self.enter() {
                    self.leave();
                    return self.error_expr();
                }
                let e = self.if_expr();
                self.leave();
                Some(Box::new(e))
            } else {
                let b = self.expect_block("`else`");
                let span = b.span;
                Some(Box::new(self.mk(ExprKind::Block(b), span)))
            }
        } else {
            None
        };
        let span = start.to(self.prev_span());
        self.mk(
            ExprKind::If {
                cond: Box::new(cond),
                then,
                else_,
            },
            span,
        )
    }

    fn match_expr(&mut self) -> Expr {
        let start = self.bump().span;
        let scrutinee = self.expr();
        if !self.at(&TokenKind::LBrace) {
            let found = describe(self.peek());
            let d = Diagnostic::error(
                self.here(),
                format!("expected `{{` after the matched value, found {found}"),
            )
            .label("the arms go in braces")
            .help("write `match value { pattern => result }`");
            self.err(d);
            let span = start.to(self.prev_span());
            let close = self.here();
            return self.mk(
                ExprKind::Match {
                    scrutinee: Box::new(scrutinee),
                    arms: Vec::new(),
                    close,
                },
                span,
            );
        }
        let open = self.bump();
        let mut arms = Vec::new();
        let close = loop {
            self.skip_newlines();
            if self.at(&TokenKind::RBrace) {
                break self.bump().span;
            }
            if self.at(&TokenKind::Eof) || self.starts_item_in_block() {
                self.unclosed(&open, &TokenKind::RBrace);
                break self.prev_span();
            }
            let before = self.pos;
            arms.push(self.arm());
            // A line break before `else` is not a statement end (1.6), so an
            // `else =>` arm arrives here directly after the previous arm.
            if self.at(&TokenKind::Else) && self.on_new_line() {
                continue;
            }
            if !self.recovering
                && !matches!(
                    self.peek(),
                    TokenKind::Comma | TokenKind::Newline | TokenKind::RBrace | TokenKind::Eof
                )
            {
                self.expected("a new line or `,` after the match arm");
            }
            if self.recovering {
                self.sync_stmt();
            }
            self.eat(&TokenKind::Comma);
            if self.pos == before {
                self.bump();
            }
        };
        let span = start.to(close);
        self.mk(
            ExprKind::Match {
                scrutinee: Box::new(scrutinee),
                arms,
                close,
            },
            span,
        )
    }

    fn arm(&mut self) -> Arm {
        let start = self.span();
        if self.at(&TokenKind::Else)
            || matches!(self.peek(), TokenKind::Lower(n) if n == "default")
                && matches!(self.peek_at(1), TokenKind::FatArrow | TokenKind::Colon)
        {
            let d = Diagnostic::error(self.span(), "the catch-all pattern is `_`")
                .label("write `_` here")
                .help("for example `_ => value`");
            self.soft(d);
        }
        if matches!(self.peek(), TokenKind::Lower(n) if n == "case")
            && !matches!(self.peek_at(1), TokenKind::FatArrow)
        {
            let d = Diagnostic::error(self.span(), "match arms do not start with `case`")
                .label("remove `case`")
                .help("an arm is written `pattern => result`");
            self.soft(d);
            self.bump();
        }
        let pat = if self.at(&TokenKind::Else) {
            let span = self.bump().span;
            Pattern {
                id: self.id(),
                kind: PatKind::Wildcard,
                span,
            }
        } else {
            self.pattern()
        };
        let guard = if self.eat(&TokenKind::If) {
            Some(self.expr())
        } else {
            None
        };
        if !self.eat(&TokenKind::FatArrow) {
            if self.at(&TokenKind::Arrow) || self.at(&TokenKind::Colon) {
                let found = token_text(self.peek());
                let d = Diagnostic::error(self.span(), "match arms use `=>`")
                    .label(format!("replace `{found}` with `=>`"));
                self.soft(d);
                self.bump();
            } else {
                let found = describe(self.peek());
                let d = Diagnostic::error(
                    self.here(),
                    format!("expected `=>` after the pattern, found {found}"),
                )
                .label("expected `=>`")
                .help("an arm is written `pattern => result`");
                self.err(d);
                let body = self.error_expr();
                return Arm {
                    pat,
                    guard,
                    body,
                    span: start.to(self.prev_span()),
                };
            }
        }
        let body = if self.at(&TokenKind::LBrace) {
            let b = self.block();
            let span = b.span;
            self.mk(ExprKind::Block(b), span)
        } else {
            self.expr()
        };
        Arm {
            pat,
            guard,
            body,
            span: start.to(self.prev_span()),
        }
    }

    fn lambda(&mut self) -> Expr {
        let start = self.span();
        if matches!(self.peek_at(1), TokenKind::Lower(_) | TokenKind::Upper(_)) {
            let d = Diagnostic::error(start, "functions cannot be declared inside a function")
                .label("a named function must be at the top level")
                .help("move it out, or bind a lambda: `let name = fn(x) => ...`");
            self.err(d);
            return self.error_expr();
        }
        self.bump();
        if !self.at(&TokenKind::LParen) {
            self.expected("`(` after `fn`");
            return self.error_expr();
        }
        let (params, params_span) = self.params();
        // `-> Type`, `-> (A, B)`, `-> fn(A) -> B` or `-> module.Type`.
        let type_follows = matches!(
            self.peek_at(1),
            TokenKind::Upper(_) | TokenKind::LParen | TokenKind::Fn
        ) || matches!(self.peek_at(1), TokenKind::Lower(_))
            && matches!(self.peek_at(2), TokenKind::Dot);
        let ret = if self.at(&TokenKind::Arrow) && type_follows {
            self.bump();
            Some(self.ty())
        } else {
            None
        };
        let body = match self.peek() {
            TokenKind::LBrace => FnBody::Block(self.block()),
            TokenKind::Arrow => {
                // `fn(a, b) -> a + b`: the arrow was meant to start the body.
                let d = Diagnostic::error(self.span(), "a lambda body starts with `=>`")
                    .label("replace `->` with `=>`")
                    .help("`->` gives the return type: `fn(x) -> Int => x + 1`");
                self.soft(d);
                self.bump();
                FnBody::Expr(Box::new(self.expr()))
            }
            TokenKind::FatArrow if matches!(self.peek_at(1), TokenKind::LBrace) => {
                self.arrow_before_block();
                FnBody::Block(self.block())
            }
            TokenKind::FatArrow => {
                self.bump();
                FnBody::Expr(Box::new(self.expr()))
            }
            _ => {
                let found = describe(self.peek());
                let d = Diagnostic::error(
                    self.here(),
                    format!("expected a lambda body, found {found}"),
                )
                .label("expected `=>` or `{`")
                .help("write `fn(x) => x + 1` or `fn(x) { ... }`");
                self.err(d);
                FnBody::Expr(Box::new(self.error_expr()))
            }
        };
        let span = start.to(self.prev_span());
        self.mk(
            ExprKind::Lambda {
                params,
                params_span,
                ret,
                body: Box::new(body),
            },
            span,
        )
    }

    // ----- patterns ---------------------------------------------------------------

    fn mk_pat(&mut self, kind: PatKind, span: Span) -> Pattern {
        Pattern {
            id: self.id(),
            kind,
            span,
        }
    }

    fn pattern(&mut self) -> Pattern {
        let start = self.span();
        if !self.enter() {
            self.leave();
            return self.mk_pat(PatKind::Error, start);
        }
        let first = self.pattern_alt();
        let result = if self.at(&TokenKind::Pipe) {
            // `(a | b) | c` is the same pattern as `a | b | c`; keep one flat
            // list so that the tree does not depend on the parentheses.
            let mut alts = Vec::new();
            let mut add = |p: Pattern| match p.kind {
                PatKind::Or(inner) => alts.extend(inner),
                _ => alts.push(p),
            };
            add(first);
            while self.eat(&TokenKind::Pipe) {
                add(self.pattern_alt());
            }
            let span = start.to(self.prev_span());
            self.mk_pat(PatKind::Or(alts), span)
        } else {
            first
        };
        self.leave();
        result
    }

    fn pattern_alt(&mut self) -> Pattern {
        let start = self.span();
        match self.peek().clone() {
            TokenKind::Underscore => {
                self.bump();
                self.mk_pat(PatKind::Wildcard, start)
            }
            TokenKind::Lower(name) => {
                if matches!(self.peek_at(1), TokenKind::Dot) {
                    let mut qualifier = Vec::new();
                    while matches!(self.peek(), TokenKind::Lower(_))
                        && matches!(self.peek_at(1), TokenKind::Dot)
                    {
                        qualifier.push(self.ident());
                        self.bump();
                    }
                    if !matches!(self.peek(), TokenKind::Upper(_)) {
                        self.expected("an enum or variant name");
                        return self.mk_pat(PatKind::Error, start);
                    }
                    return self.variant_pattern(qualifier, start);
                }
                self.bump();
                self.mk_pat(PatKind::Bind(name), start)
            }
            TokenKind::Minus => {
                self.bump();
                if let TokenKind::Int(value) = *self.peek() {
                    let end = self.bump().span;
                    self.mk_pat(
                        PatKind::Int {
                            negative: true,
                            value,
                        },
                        start.to(end),
                    )
                } else {
                    if matches!(self.peek(), TokenKind::Float(_)) {
                        self.float_pattern_error();
                        self.bump();
                    } else {
                        self.expected("a number after `-`");
                    }
                    self.mk_pat(PatKind::Error, start)
                }
            }
            TokenKind::Int(value) => {
                self.bump();
                self.mk_pat(
                    PatKind::Int {
                        negative: false,
                        value,
                    },
                    start,
                )
            }
            TokenKind::Float(_) => {
                self.float_pattern_error();
                self.bump();
                self.mk_pat(PatKind::Error, start)
            }
            TokenKind::Char(v) => {
                self.bump();
                self.mk_pat(PatKind::Char(v), start)
            }
            TokenKind::True => {
                self.bump();
                self.mk_pat(PatKind::Bool(true), start)
            }
            TokenKind::False => {
                self.bump();
                self.mk_pat(PatKind::Bool(false), start)
            }
            TokenKind::Str(parts) => {
                self.bump();
                match parts.as_slice() {
                    [] => self.mk_pat(
                        PatKind::Str {
                            raw: String::new(),
                            value: Vec::new(),
                        },
                        start,
                    ),
                    [StrTok::Lit { raw, value, .. }] => self.mk_pat(
                        PatKind::Str {
                            raw: raw.clone(),
                            value: value.clone(),
                        },
                        start,
                    ),
                    [StrTok::Raw { .. }] => {
                        let d = Diagnostic::error(start, "a string pattern is written with double quotes")
                            .label("this is a raw string")
                            .help("write the text as \"...\", with `\\\\` for a backslash and `\\{` for a brace");
                        self.soft(d);
                        self.mk_pat(PatKind::Error, start)
                    }
                    _ => {
                        let d = Diagnostic::error(start, "a string pattern cannot contain `{...}`")
                            .label("patterns compare against fixed text")
                            .help("bind the value to a name and compare it in an `if` guard");
                        self.soft(d);
                        self.mk_pat(PatKind::Error, start)
                    }
                }
            }
            TokenKind::Upper(_) => self.variant_pattern(Vec::new(), start),
            TokenKind::LParen => {
                let (items, close) = self.delimited(TokenKind::RParen, |p| Some(p.pattern()));
                let span = start.to(close);
                match items.len() {
                    0 => {
                        let d = Diagnostic::error(span, "`()` is not a pattern")
                            .label("there is nothing to match in a unit value")
                            .help("use `_` instead");
                        self.soft(d);
                        self.mk_pat(PatKind::Wildcard, span)
                    }
                    1 => {
                        let mut only = items.into_iter().next().expect("one item");
                        only.span = span;
                        only
                    }
                    _ => self.mk_pat(PatKind::Tuple(items), span),
                }
            }
            other if is_keyword(&other) => {
                let word = token_text(&other);
                let d = Diagnostic::error(
                    self.span(),
                    format!("expected a name, found keyword `{word}`"),
                )
                .label("keywords cannot be used as names")
                .help(format!("pick another name, for example `{word}_`"));
                self.err(d);
                self.mk_pat(PatKind::Error, start)
            }
            other => {
                let found = describe(&other);
                let d = Diagnostic::error(
                    self.here(),
                    format!("expected a pattern, found {found}"),
                )
                .label("expected a pattern")
                .help(
                    "a pattern is a name, `_`, a literal, a variant such as `Some(x)`, or a tuple",
                );
                self.err(d);
                self.mk_pat(PatKind::Error, start)
            }
        }
    }

    fn float_pattern_error(&mut self) {
        let d = Diagnostic::error(self.span(), "float literals cannot be used as patterns")
            .label("floats are compared with `==` or `<`")
            .help("bind the value to a name and test it in an `if` guard: `x if x == 1.5 => ...`");
        self.soft(d);
    }

    /// `Enum.Variant(args)` with the cursor at the first upper-case name.
    fn variant_pattern(&mut self, mut qualifier: Vec<Ident>, start: Span) -> Pattern {
        let mut name = self.ident();
        if self.at(&TokenKind::Dot) && matches!(self.peek_at(1), TokenKind::Upper(_)) {
            self.bump();
            qualifier.push(name);
            name = self.ident();
        }
        let args = if self.at(&TokenKind::LParen) {
            Some(self.delimited(TokenKind::RParen, |p| Some(p.pattern())).0)
        } else {
            None
        };
        let span = start.to(self.prev_span());
        self.mk_pat(
            PatKind::Variant {
                qualifier,
                name,
                args,
            },
            span,
        )
    }
}

/// True if an expression can be assigned to.
fn is_place(e: &Expr) -> bool {
    matches!(
        e.kind,
        ExprKind::Name(_) | ExprKind::Field { .. } | ExprKind::Index { .. }
    )
}

/// Words that declare things in other languages. At the start of a line at
/// the top level they get a message that names the Tarn way.
fn foreign_item_keyword(word: &str) -> bool {
    matches!(
        word,
        "func"
            | "function"
            | "def"
            | "fun"
            | "proc"
            | "class"
            | "record"
            | "type"
            | "data"
            | "impl"
            | "import"
            | "from"
            | "include"
            | "require"
            | "const"
            | "static"
            | "val"
            | "interface"
            | "trait"
            | "protocol"
    )
}

/// True for a token that can begin an expression.
fn starts_expr(kind: &TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::Int(_)
            | TokenKind::Float(_)
            | TokenKind::Char(_)
            | TokenKind::Str(_)
            | TokenKind::Lower(_)
            | TokenKind::Upper(_)
            | TokenKind::LParen
            | TokenKind::LBracket
            | TokenKind::Minus
            | TokenKind::Tilde
            | TokenKind::Not
            | TokenKind::If
            | TokenKind::Match
            | TokenKind::Fn
            | TokenKind::True
            | TokenKind::False
    )
}

fn lower_first(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_ascii_lowercase().to_string() + c.as_str(),
        None => String::new(),
    }
}

fn upper_first(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_ascii_uppercase().to_string() + c.as_str(),
        None => String::new(),
    }
}

fn join_path(path: &[Ident]) -> String {
    path.iter()
        .map(|i| i.name.as_str())
        .collect::<Vec<_>>()
        .join(".")
}

/// The Tarn spelling of a type name borrowed from another language.
fn type_hint(word: &str) -> Option<&'static str> {
    Some(match word {
        "int" | "integer" | "long" | "i8" | "i16" | "i32" | "i64" | "u8" | "u16" | "u32"
        | "u64" | "usize" | "isize" | "number" => "Int",
        "float" | "double" | "f32" | "f64" | "real" => "Float",
        "bool" | "boolean" => "Bool",
        "str" | "string" | "char" => "Str",
        "void" | "unit" | "nil" | "none" => "()",
        "list" | "array" | "vec" | "vector" => "List[T]",
        "map" | "dict" | "hash" | "hashmap" => "Map[K, V]",
        "option" | "optional" | "maybe" => "T?",
        _ => return None,
    })
}
