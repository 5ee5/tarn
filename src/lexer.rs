//! The lexer: source text to tokens.
//!
//! Three things happen here that are easy to miss:
//!
//! - String literals are split into literal pieces and interpolated
//!   expressions, and the tokens of each interpolation are lexed on the spot.
//! - Comments are collected on the side, for the formatter.
//! - After lexing, [`apply_newline_rules`] removes the newlines that do not end
//!   a statement (SPEC 1.6), so the parser only ever sees significant ones.

use crate::diag::Diagnostic;
use crate::source::{FileId, Span};

#[derive(Clone, Debug, PartialEq)]
pub enum TokenKind {
    Lower(String),
    Upper(String),
    /// The magnitude of an integer literal; `2^63` is allowed here so that
    /// `-9223372036854775808` can be written.
    Int(u64),
    Float(f64),
    Char(u32),
    Str(Vec<StrTok>),

    And,
    Assert,
    Break,
    Continue,
    Else,
    Enum,
    False,
    Fn,
    For,
    If,
    In,
    Let,
    Match,
    Not,
    Or,
    Pub,
    Return,
    Struct,
    Test,
    True,
    Use,
    Var,
    While,

    LParen,
    RParen,
    LBracket,
    RBracket,
    LBrace,
    RBrace,
    Comma,
    Dot,
    DotDot,
    DotDotEq,
    Colon,
    Semi,
    Question,
    Arrow,
    FatArrow,
    Underscore,
    Eq,
    EqEq,
    NotEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    PlusEq,
    MinusEq,
    StarEq,
    SlashEq,
    PercentEq,
    Amp,
    Pipe,
    Caret,
    Tilde,
    Shl,
    Shr,

    Newline,
    Eof,
    /// Something the lexer could not make sense of; already reported.
    Error,
}

/// One piece of a string literal.
#[derive(Clone, Debug, PartialEq)]
pub enum StrTok {
    /// Literal text. `raw` is the spelling in the source (escapes intact),
    /// `value` the bytes it stands for.
    Lit {
        raw: String,
        value: Vec<u8>,
        span: Span,
    },
    /// `{ ... }`: the tokens between the braces, ending in `Eof`.
    Interp { tokens: Vec<Token>, span: Span },
    /// The whole of a raw string, `` `text` ``: no escapes, no interpolation.
    Raw { text: String, span: Span },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Comment {
    /// Covers `//` and the text, not the line ending.
    pub span: Span,
    pub text: String,
}

pub struct Lexed {
    pub tokens: Vec<Token>,
    pub comments: Vec<Comment>,
    pub errors: Vec<Diagnostic>,
    /// The text ends inside a raw string: more lines may close it.
    pub unclosed_raw: bool,
}

/// Lexes a whole file. The result always ends with an `Eof` token.
pub fn lex(file: FileId, text: &str) -> Lexed {
    let mut lx = Lexer {
        file,
        text,
        src: text.as_bytes(),
        pos: 0,
        after_dot: false,
        comments: Vec::new(),
        errors: Vec::new(),
        semicolons: 0,
        interp_depth: 0,
        unclosed_raw: false,
    };
    let mut tokens = Vec::new();
    loop {
        let t = lx.next_token();
        let done = t.kind == TokenKind::Eof;
        tokens.push(t);
        if done {
            break;
        }
    }
    let tokens = apply_newline_rules(tokens, &mut lx);
    Lexed {
        tokens,
        comments: lx.comments,
        errors: lx.errors,
        unclosed_raw: lx.unclosed_raw,
    }
}

pub fn keyword(word: &str) -> Option<TokenKind> {
    use TokenKind::*;
    Some(match word {
        "and" => And,
        "assert" => Assert,
        "break" => Break,
        "continue" => Continue,
        "else" => Else,
        "enum" => Enum,
        "false" => False,
        "fn" => Fn,
        "for" => For,
        "if" => If,
        "in" => In,
        "let" => Let,
        "match" => Match,
        "not" => Not,
        "or" => Or,
        "pub" => Pub,
        "return" => Return,
        "struct" => Struct,
        "test" => Test,
        "true" => True,
        "use" => Use,
        "var" => Var,
        "while" => While,
        _ => return None,
    })
}

struct Lexer<'a> {
    file: FileId,
    text: &'a str,
    src: &'a [u8],
    pos: usize,
    /// The previous token was `.`, so digits form a tuple index (`pair.0.1`),
    /// never a float.
    after_dot: bool,
    comments: Vec<Comment>,
    errors: Vec<Diagnostic>,
    semicolons: usize,
    /// How many string interpolations enclose the cursor.
    interp_depth: u32,
    unclosed_raw: bool,
}

/// Interpolations nest by recursion; this bound keeps hostile input from
/// overflowing the stack.
const MAX_INTERP_DEPTH: u32 = 16;

enum Escape {
    Byte(u8),
    Char(char),
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

impl<'a> Lexer<'a> {
    fn span(&self, lo: usize, hi: usize) -> Span {
        Span::new(self.file, lo, hi)
    }

    fn peek(&self) -> Option<u8> {
        self.src.get(self.pos).copied()
    }

    fn peek_at(&self, n: usize) -> Option<u8> {
        self.src.get(self.pos + n).copied()
    }

    fn error(&mut self, d: Diagnostic) {
        self.errors.push(d);
    }

    fn next_token(&mut self) -> Token {
        // Skip blanks and comments.
        loop {
            match self.peek() {
                Some(b' ' | b'\t' | b'\r') => self.pos += 1,
                Some(b'/') if self.peek_at(1) == Some(b'*') => {
                    // Not part of the language, but common enough to deserve
                    // its own message. Skip it like a comment.
                    let start = self.pos;
                    let end = match self.text[start + 2..].find("*/") {
                        Some(i) => start + 2 + i + 2,
                        None => self.text[start..]
                            .find('\n')
                            .map_or(self.text.len(), |i| start + i),
                    };
                    let span = self.span(start, start + 2);
                    self.error(
                        Diagnostic::error(span, "Tarn has no block comments")
                            .label("`/*` does not start a comment")
                            .help("start each comment line with `//`"),
                    );
                    self.pos = end;
                }
                Some(b'/') if self.peek_at(1) == Some(b'/') => {
                    let start = self.pos;
                    while let Some(b) = self.peek() {
                        if b == b'\n' {
                            break;
                        }
                        self.pos += 1;
                    }
                    let text = self.text[start..self.pos].trim_end().to_string();
                    let span = self.span(start, start + text.len());
                    self.comments.push(Comment { span, text });
                }
                _ => break,
            }
        }

        let start = self.pos;
        let Some(b) = self.peek() else {
            return Token {
                kind: TokenKind::Eof,
                span: self.span(start, start),
            };
        };
        let was_after_dot = std::mem::replace(&mut self.after_dot, false);

        let kind = match b {
            b'\n' => {
                self.pos += 1;
                TokenKind::Newline
            }
            b'a'..=b'z' | b'_' => {
                while self.peek().is_some_and(is_ident_byte) {
                    self.pos += 1;
                }
                let word = &self.text[start..self.pos];
                if word == "_" {
                    TokenKind::Underscore
                } else if let Some(k) = keyword(word) {
                    k
                } else {
                    TokenKind::Lower(word.to_string())
                }
            }
            b'A'..=b'Z' => {
                while self.peek().is_some_and(is_ident_byte) {
                    self.pos += 1;
                }
                TokenKind::Upper(self.text[start..self.pos].to_string())
            }
            b'0'..=b'9' => self.number(start, was_after_dot),
            b'"' => {
                self.pos += 1;
                self.string(start)
            }
            b'`' => {
                self.pos += 1;
                self.raw_string(start)
            }
            b'\'' => {
                self.pos += 1;
                self.char_literal(start)
            }
            _ => self.punct(start, b),
        };
        if kind == TokenKind::Dot {
            self.after_dot = true;
        }
        Token {
            kind,
            span: self.span(start, self.pos),
        }
    }

    fn punct(&mut self, start: usize, b: u8) -> TokenKind {
        use TokenKind::*;
        let next = self.peek_at(1);
        let (kind, len) = match (b, next) {
            (b'(', _) => (LParen, 1),
            (b')', _) => (RParen, 1),
            (b'[', _) => (LBracket, 1),
            (b']', _) => (RBracket, 1),
            (b'{', _) => (LBrace, 1),
            (b'}', _) => (RBrace, 1),
            (b',', _) => (Comma, 1),
            (b':', _) => (Colon, 1),
            (b';', _) => (Semi, 1),
            (b'?', _) => (Question, 1),
            (b'~', _) => (Tilde, 1),
            (b'^', _) => (Caret, 1),
            (b'.', Some(b'.')) => {
                if self.peek_at(2) == Some(b'=') {
                    (DotDotEq, 3)
                } else {
                    (DotDot, 2)
                }
            }
            (b'.', _) => (Dot, 1),
            (b'-', Some(b'>')) => (Arrow, 2),
            (b'-', Some(b'=')) => (MinusEq, 2),
            (b'-', Some(b'-')) if self.ends_statement(self.pos + 2) => {
                let span = self.span(start, start + 2);
                self.error(
                    Diagnostic::error(span, "Tarn has no `--` operator")
                        .label("not an operator")
                        .help("write `x -= 1`"),
                );
                self.pos += 2;
                return Error;
            }
            (b'-', _) => (Minus, 1),
            (b'+', Some(b'=')) => (PlusEq, 2),
            (b'+', Some(b'+')) if self.ends_statement(self.pos + 2) => {
                let span = self.span(start, start + 2);
                self.error(
                    Diagnostic::error(span, "Tarn has no `++` operator")
                        .label("not an operator")
                        .help("write `x += 1`"),
                );
                self.pos += 2;
                return Error;
            }
            (b'+', _) => (Plus, 1),
            (b'*', Some(b'=')) => (StarEq, 2),
            (b'*', _) => (Star, 1),
            (b'/', Some(b'=')) => (SlashEq, 2),
            (b'/', _) => (Slash, 1),
            (b'%', Some(b'=')) => (PercentEq, 2),
            (b'%', _) => (Percent, 1),
            (b'=', Some(b'=')) => (EqEq, 2),
            (b'=', Some(b'>')) => (FatArrow, 2),
            (b'=', _) => (Eq, 1),
            (b'!', Some(b'=')) => (NotEq, 2),
            (b'!', _) => {
                let span = self.span(start, start + 1);
                self.error(
                    Diagnostic::error(span, "`!` is not an operator in Tarn")
                        .label("use `not`")
                        .help("write `not x` instead of `!x`"),
                );
                (Not, 1)
            }
            (b'<', Some(b'=')) => (LtEq, 2),
            (b'<', Some(b'<')) => (Shl, 2),
            (b'<', _) => (Lt, 1),
            (b'>', Some(b'=')) => (GtEq, 2),
            (b'>', Some(b'>')) => (Shr, 2),
            (b'>', _) => (Gt, 1),
            (b'&', Some(b'&')) => {
                let span = self.span(start, start + 2);
                self.error(
                    Diagnostic::error(span, "`&&` is not an operator in Tarn")
                        .label("use `and`")
                        .help("write `a and b`"),
                );
                (And, 2)
            }
            (b'&', _) => (Amp, 1),
            (b'|', Some(b'|')) => {
                let span = self.span(start, start + 2);
                self.error(
                    Diagnostic::error(span, "`||` is not an operator in Tarn")
                        .label("use `or`")
                        .help("write `a or b`"),
                );
                (Or, 2)
            }
            (b'|', _) => (Pipe, 1),
            _ => {
                // An unknown character. Take the whole UTF-8 character so the
                // lexer stays on a boundary.
                let ch = self.text[start..].chars().next().unwrap_or('?');
                self.pos += ch.len_utf8();
                let span = self.span(start, self.pos);
                let d = if ch.is_ascii() {
                    Diagnostic::error(
                        span,
                        format!("unexpected character `{}`", ch.escape_default()),
                    )
                    .label("not part of any token")
                } else {
                    Diagnostic::error(span, format!("unexpected character `{ch}`"))
                        .label("only ASCII is allowed outside strings and comments")
                };
                let d = if ch == '#' {
                    d.help("comments start with `//`")
                } else {
                    d
                };
                self.error(d);
                return Error;
            }
        };
        self.pos += len;
        kind
    }

    /// True if nothing but blanks stands between `at` and the end of the
    /// statement. Used to recognise `x++` without misreading `a + +b`.
    fn ends_statement(&self, at: usize) -> bool {
        let mut i = at;
        while let Some(&b) = self.src.get(i) {
            match b {
                b' ' | b'\t' | b'\r' => i += 1,
                b'\n' | b';' | b')' | b'}' => return true,
                b'/' => return self.src.get(i + 1) == Some(&b'/'),
                _ => return false,
            }
        }
        true
    }

    fn number(&mut self, start: usize, after_dot: bool) -> TokenKind {
        let radix = match (self.peek(), self.peek_at(1)) {
            (Some(b'0'), Some(b'x' | b'X')) => 16,
            (Some(b'0'), Some(b'b' | b'B')) => 2,
            _ => 10,
        };
        if radix != 10 && !after_dot {
            self.pos += 2;
            let digits_start = self.pos;
            while self.peek().is_some_and(is_ident_byte) {
                self.pos += 1;
            }
            let digits: String = self.text[digits_start..self.pos]
                .chars()
                .filter(|&c| c != '_')
                .collect();
            let span = self.span(start, self.pos);
            if digits.is_empty() {
                self.error(
                    Diagnostic::error(span, "this number has no digits")
                        .label("digits expected after the prefix"),
                );
                return TokenKind::Error;
            }
            return match u64::from_str_radix(&digits, radix) {
                Ok(v) if v <= (1 << 63) => TokenKind::Int(v),
                Ok(_) => self.too_large(span),
                Err(_) if digits.chars().all(|c| c.is_digit(radix)) => self.too_large(span),
                Err(_) => {
                    let kind = if radix == 16 { "hexadecimal" } else { "binary" };
                    self.error(
                        Diagnostic::error(span, format!("invalid {kind} number"))
                            .label(format!("not all of these are {kind} digits")),
                    );
                    TokenKind::Error
                }
            };
        }

        while self.peek().is_some_and(|b| b.is_ascii_digit() || b == b'_') {
            self.pos += 1;
        }
        let mut is_float = false;
        if !after_dot {
            if self.peek() == Some(b'.') && self.peek_at(1).is_some_and(|b| b.is_ascii_digit()) {
                is_float = true;
                self.pos += 1;
                while self.peek().is_some_and(|b| b.is_ascii_digit() || b == b'_') {
                    self.pos += 1;
                }
            }
            if matches!(self.peek(), Some(b'e' | b'E')) {
                let sign = usize::from(matches!(self.peek_at(1), Some(b'+' | b'-')));
                if self.peek_at(1 + sign).is_some_and(|b| b.is_ascii_digit()) {
                    is_float = true;
                    self.pos += 1 + sign;
                    while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                        self.pos += 1;
                    }
                }
            }
        }
        // `12abc` is one malformed number, not a number followed by a name.
        if !after_dot && self.peek().is_some_and(is_ident_byte) {
            while self.peek().is_some_and(is_ident_byte) {
                self.pos += 1;
            }
            let span = self.span(start, self.pos);
            self.error(
                Diagnostic::error(span, "invalid number")
                    .label("a number cannot be followed directly by letters")
                    .help("put a space or an operator between the number and the name"),
            );
            return TokenKind::Error;
        }

        let digits: String = self.text[start..self.pos]
            .chars()
            .filter(|&c| c != '_')
            .collect();
        let span = self.span(start, self.pos);
        if is_float {
            match digits.parse::<f64>() {
                Ok(v) if v.is_finite() => TokenKind::Float(v),
                _ => {
                    self.error(
                        Diagnostic::error(span, "float literal is too large")
                            .label("does not fit in a Float"),
                    );
                    TokenKind::Error
                }
            }
        } else {
            match digits.parse::<u64>() {
                Ok(v) if v <= (1 << 63) => TokenKind::Int(v),
                _ => self.too_large(span),
            }
        }
    }

    fn too_large(&mut self, span: Span) -> TokenKind {
        self.error(
            Diagnostic::error(span, "integer literal is too large")
                .label("does not fit in a 64-bit Int")
                .help("the largest Int is 9223372036854775807; use a Float for larger numbers"),
        );
        TokenKind::Error
    }

    /// Reads an escape sequence; `self.pos` is at the backslash.
    fn escape(&mut self) -> Option<Escape> {
        let start = self.pos;
        self.pos += 1;
        let b = self.peek()?;
        self.pos += 1;
        Some(match b {
            b'n' => Escape::Byte(b'\n'),
            b'r' => Escape::Byte(b'\r'),
            b't' => Escape::Byte(b'\t'),
            b'0' => Escape::Byte(0),
            b'\\' => Escape::Byte(b'\\'),
            b'"' => Escape::Byte(b'"'),
            b'\'' => Escape::Byte(b'\''),
            b'{' => Escape::Byte(b'{'),
            b'}' => Escape::Byte(b'}'),
            b'x' => {
                let hex = self.text.get(self.pos..self.pos + 2).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(v) if hex.len() == 2 => {
                        self.pos += 2;
                        Escape::Byte(v)
                    }
                    _ => {
                        let span = self.span(start, self.pos);
                        self.error(
                            Diagnostic::error(span, "invalid `\\x` escape")
                                .label("expected two hexadecimal digits")
                                .help("write a byte as `\\x41`"),
                        );
                        return None;
                    }
                }
            }
            b'u' => {
                let bad = |lx: &mut Lexer, end: usize| {
                    let span = lx.span(start, end);
                    lx.error(
                        Diagnostic::error(span, "invalid `\\u` escape")
                            .label("expected `\\u{...}` with 1 to 6 hexadecimal digits")
                            .help("write a code point as `\\u{1F600}`"),
                    );
                };
                if self.peek() != Some(b'{') {
                    bad(self, self.pos);
                    return None;
                }
                let digits_start = self.pos + 1;
                let mut end = digits_start;
                while self.src.get(end).is_some_and(|b| b.is_ascii_hexdigit()) {
                    end += 1;
                }
                if self.src.get(end) != Some(&b'}') || end == digits_start || end - digits_start > 6
                {
                    bad(self, end);
                    self.pos = end;
                    return None;
                }
                let value = u32::from_str_radix(&self.text[digits_start..end], 16).unwrap_or(0);
                self.pos = end + 1;
                match char::from_u32(value) {
                    Some(c) => Escape::Char(c),
                    None => {
                        let span = self.span(start, self.pos);
                        self.error(
                            Diagnostic::error(span, "invalid `\\u` escape")
                                .label("not a Unicode code point"),
                        );
                        return None;
                    }
                }
            }
            _ => {
                // Step back so a multi-byte character is taken whole.
                self.pos -= 1;
                let ch = self.text[self.pos..].chars().next().unwrap_or('?');
                self.pos += ch.len_utf8();
                let span = self.span(start, self.pos);
                self.error(
                    Diagnostic::error(span, format!("unknown escape `\\{ch}`"))
                        .label("not an escape sequence")
                        .help(
                            "the escapes are \\n \\r \\t \\0 \\\\ \\\" \\' \\{ \\} \\xNN \\u{N}; \
                             write `\\\\` for a backslash",
                        ),
                );
                return None;
            }
        })
    }

    /// Lexes the rest of a raw string; the opening backquote is consumed.
    /// Everything up to the next backquote is the string, line breaks
    /// included.
    fn raw_string(&mut self, start: usize) -> TokenKind {
        let Some(len) = self.text[self.pos..].find('`') else {
            // Report it where it opens: the rest of the file is no help.
            let line_end = self.text[start..]
                .find('\n')
                .map_or(self.text.len(), |i| start + i);
            let span = self.span(start, line_end);
            self.error(
                Diagnostic::error(span, "this raw string is never closed")
                    .label("the closing backquote is missing")
                    .help("a raw string runs from one ` to the next, also over several lines"),
            );
            // Go on with the next line, so that this mistake does not hide
            // the brackets and the errors of the rest of the file.
            self.pos = line_end;
            self.unclosed_raw = true;
            return TokenKind::Error;
        };
        let text = self.text[self.pos..self.pos + len].to_string();
        self.pos += len + 1;
        TokenKind::Str(vec![StrTok::Raw {
            text,
            span: self.span(start, self.pos),
        }])
    }

    /// Lexes the rest of a string literal; the opening quote is consumed.
    fn string(&mut self, start: usize) -> TokenKind {
        let mut parts: Vec<StrTok> = Vec::new();
        let mut raw_start = self.pos;
        let mut value: Vec<u8> = Vec::new();

        macro_rules! flush {
            () => {
                if self.pos > raw_start {
                    parts.push(StrTok::Lit {
                        raw: self.text[raw_start..self.pos].to_string(),
                        value: std::mem::take(&mut value),
                        span: self.span(raw_start, self.pos),
                    });
                }
            };
        }

        loop {
            match self.peek() {
                None | Some(b'\n') => {
                    flush!();
                    let span = self.span(start, self.pos);
                    self.error(
                        Diagnostic::error(span, "this string is never closed")
                            .label("the closing `\"` is missing")
                            .help("strings end on the line they start; use `\\n` for a line break"),
                    );
                    break;
                }
                Some(b'"') => {
                    flush!();
                    self.pos += 1;
                    break;
                }
                Some(b'\\') => match self.escape() {
                    Some(Escape::Byte(b)) => value.push(b),
                    Some(Escape::Char(c)) => {
                        let mut buf = [0u8; 4];
                        value.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                    }
                    None => {}
                },
                Some(b'{') => {
                    flush!();
                    let open = self.pos;
                    self.pos += 1;
                    if self.interp_depth >= MAX_INTERP_DEPTH {
                        let span = self.span(open, open + 1);
                        self.error(
                            Diagnostic::error(span, "string interpolation is nested too deeply")
                                .label("more than 16 levels of `{...}` inside strings")
                                .help("compute the inner text in a `let` first"),
                        );
                        // Skip the rest of the line; the string is abandoned.
                        while self.peek().is_some_and(|b| b != b'\n') {
                            self.pos += 1;
                        }
                        return TokenKind::Str(parts);
                    }
                    self.interp_depth += 1;
                    let (tokens, closed) = self.interpolation(open);
                    self.interp_depth -= 1;
                    if !closed {
                        // The line ended inside `{ ... }`; the error is
                        // already reported and the string ends here.
                        return TokenKind::Str(parts);
                    }
                    parts.push(StrTok::Interp {
                        tokens,
                        span: self.span(open, self.pos),
                    });
                    raw_start = self.pos;
                }
                Some(b) => {
                    value.push(b);
                    self.pos += 1;
                }
            }
        }
        TokenKind::Str(parts)
    }

    /// Lexes the tokens of `{ ... }` inside a string. Returns the tokens
    /// (ending in `Eof`) and whether the closing brace was found.
    fn interpolation(&mut self, open: usize) -> (Vec<Token>, bool) {
        let mut tokens = Vec::new();
        let mut depth = 0usize;
        // Where the error list stood before the last token, if that token was
        // a string that ran to the end of the line. In `"a {b"` the final
        // quote opens such a string; the unclosed brace is the real mistake
        // and the only one worth reporting.
        let mut open_string: Option<usize> = None;
        loop {
            let errors_before = self.errors.len();
            let t = self.next_token();
            let ran_off = matches!(t.kind, TokenKind::Str(_))
                && self.errors.len() > errors_before
                && matches!(self.peek(), None | Some(b'\n'));
            let previous = std::mem::replace(&mut open_string, ran_off.then_some(errors_before));
            match t.kind {
                TokenKind::Eof | TokenKind::Newline => {
                    self.pos = t.span.lo as usize;
                    if let Some(n) = previous {
                        self.errors.truncate(n);
                    }
                    let span = self.span(open, open + 1);
                    self.error(
                        Diagnostic::error(span, "this `{` in a string is never closed")
                            .label("starts an interpolated expression")
                            .help("close it with `}`, or write `\\{` for a literal brace"),
                    );
                    return (tokens, false);
                }
                TokenKind::LBrace => {
                    depth += 1;
                    tokens.push(t);
                }
                TokenKind::RBrace if depth == 0 => {
                    if tokens.is_empty() {
                        let span = self.span(open, self.pos);
                        self.error(
                            Diagnostic::error(span, "empty interpolation")
                                .label("there is no expression between the braces")
                                .help("write `\\{\\}` for literal braces"),
                        );
                    }
                    tokens.push(Token {
                        kind: TokenKind::Eof,
                        span: t.span,
                    });
                    return (tokens, true);
                }
                TokenKind::RBrace => {
                    depth -= 1;
                    tokens.push(t);
                }
                _ => tokens.push(t),
            }
        }
    }

    /// Lexes the rest of a character literal; the opening quote is consumed.
    fn char_literal(&mut self, start: usize) -> TokenKind {
        let value = match self.peek() {
            None | Some(b'\n') => None,
            Some(b'\'') => {
                self.pos += 1;
                let span = self.span(start, self.pos);
                self.error(
                    Diagnostic::error(span, "empty character literal")
                        .label("there is no character between the quotes")
                        .help("for an empty string write `\"\"`"),
                );
                return TokenKind::Error;
            }
            Some(b'\\') => match self.escape() {
                Some(Escape::Byte(b)) => Some(u32::from(b)),
                Some(Escape::Char(c)) => Some(c as u32),
                None => Some(0),
            },
            Some(_) => {
                let ch = self.text[self.pos..].chars().next().unwrap_or('?');
                self.pos += ch.len_utf8();
                Some(ch as u32)
            }
        };
        if let Some(v) = value
            && self.peek() == Some(b'\'')
        {
            self.pos += 1;
            return TokenKind::Char(v);
        }

        // Not closed right after one character. If a quote follows later on
        // this line, the user most likely meant a string.
        let rest_end = self.text[self.pos..]
            .find('\n')
            .map_or(self.text.len(), |i| self.pos + i);
        if value.is_some()
            && let Some(i) = self.text[self.pos..rest_end].find('\'')
        {
            let inner = self.text[start + 1..self.pos + i].to_string();
            self.pos += i + 1;
            let span = self.span(start, self.pos);
            self.error(
                Diagnostic::error(span, "a character literal holds exactly one character")
                    .label("more than one character")
                    .help(format!("strings use double quotes: \"{inner}\"")),
            );
            return TokenKind::Error;
        }
        let span = self.span(start, self.pos);
        self.error(
            Diagnostic::error(span, "this character literal is never closed")
                .label("the closing `'` is missing")
                .help("a character literal looks like `'a'`; strings use double quotes"),
        );
        TokenKind::Error
    }
}

/// True for tokens after which an expression cannot be complete, so a newline
/// that follows them does not end the statement (SPEC 1.6, rule 2).
pub fn continues_after(kind: &TokenKind) -> bool {
    use TokenKind::*;
    matches!(
        kind,
        Plus | Minus
            | Star
            | Slash
            | Percent
            | EqEq
            | NotEq
            | Lt
            | LtEq
            | Gt
            | GtEq
            | Amp
            | Pipe
            | Caret
            | Tilde
            | Shl
            | Shr
            | Eq
            | PlusEq
            | MinusEq
            | StarEq
            | SlashEq
            | PercentEq
            | Comma
            | Dot
            | Colon
            | Arrow
            | FatArrow
            | DotDot
            | DotDotEq
            | LParen
            | LBracket
            | LBrace
            | And
            | Or
            | Not
            | If
            | Else
            | Match
            | For
            | In
            | While
            | Let
            | Var
            | Assert
            | Fn
            | Use
            | Pub
            | Struct
            | Enum
            | Test
    )
}

/// True for tokens that cannot start a statement, so a newline before them
/// does not end the previous one (SPEC 1.6, rule 3). `-` is deliberately
/// missing: a line that starts with `-` starts a new statement.
fn continues_before(kind: &TokenKind) -> bool {
    use TokenKind::*;
    matches!(
        kind,
        Dot | Question
            | Else
            | And
            | Or
            | FatArrow
            | Arrow
            | DotDot
            | DotDotEq
            | Plus
            | Star
            | Slash
            | Percent
            | EqEq
            | NotEq
            | Lt
            | LtEq
            | Gt
            | GtEq
            | Amp
            | Pipe
            | Caret
            | Shl
            | Shr
    )
}

/// Keywords that can only begin a statement or item, never continue an
/// expression.
pub fn starts_statement_only(kind: &TokenKind) -> bool {
    use TokenKind::*;
    matches!(
        kind,
        Let | Var
            | Return
            | Break
            | Continue
            | While
            | For
            | Assert
            | Struct
            | Enum
            | Use
            | Pub
            | Test
    )
}

/// Drops the newlines that do not end a statement and turns `;` into a
/// reported error followed by a newline.
fn apply_newline_rules(tokens: Vec<Token>, lx: &mut Lexer) -> Vec<Token> {
    let mut out: Vec<Token> = Vec::with_capacity(tokens.len());
    // Open brackets, innermost last.
    let mut stack: Vec<TokenKind> = Vec::new();
    let mut iter = tokens.into_iter().peekable();

    while let Some(mut tok) = iter.next() {
        match tok.kind {
            TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace => {
                stack.push(tok.kind.clone());
            }
            TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace => {
                let open = match tok.kind {
                    TokenKind::RParen => TokenKind::LParen,
                    TokenKind::RBracket => TokenKind::LBracket,
                    _ => TokenKind::LBrace,
                };
                // Pop to the matching opener if there is one; a stray closer
                // leaves the stack alone. The parser reports the mismatch.
                if let Some(i) = stack.iter().rposition(|k| *k == open) {
                    stack.truncate(i);
                }
            }
            TokenKind::Semi => {
                lx.semicolons += 1;
                if lx.semicolons <= 3 {
                    lx.errors.push(
                        Diagnostic::error(tok.span, "Tarn does not use semicolons")
                            .label("remove this `;`")
                            .help("a statement ends at the end of its line"),
                    );
                }
                tok.kind = TokenKind::Newline;
            }
            _ => {}
        }

        if tok.kind == TokenKind::Newline {
            // Look past further newlines to the next real token.
            while iter.peek().is_some_and(|t| t.kind == TokenKind::Newline) {
                iter.next();
            }
            // A line that starts with a statement keyword cannot be inside
            // `(` or `[`: the bracket was never closed. Forget it, so the
            // lines that follow are separate statements again and the parser
            // can report the missing bracket where it happened.
            if matches!(stack.last(), Some(TokenKind::LParen | TokenKind::LBracket))
                && iter.peek().is_some_and(|t| starts_statement_only(&t.kind))
            {
                let keep = stack
                    .iter()
                    .rposition(|k| *k == TokenKind::LBrace)
                    .map_or(0, |i| i + 1);
                stack.truncate(keep);
            }
            let inside_brackets =
                matches!(stack.last(), Some(TokenKind::LParen | TokenKind::LBracket));
            let prev_continues = match out.last() {
                None => true,
                Some(p) => p.kind == TokenKind::Newline || continues_after(&p.kind),
            };
            let next_continues = iter.peek().is_some_and(|t| continues_before(&t.kind));
            if inside_brackets || prev_continues || next_continues {
                continue;
            }
        }
        out.push(tok);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use TokenKind::*;

    fn kinds(src: &str) -> Vec<TokenKind> {
        let lexed = lex(FileId(0), src);
        assert!(
            lexed.errors.is_empty(),
            "unexpected errors: {:?}",
            lexed.errors
        );
        lexed.tokens.into_iter().map(|t| t.kind).collect()
    }

    fn errors(src: &str) -> Vec<String> {
        lex(FileId(0), src)
            .errors
            .into_iter()
            .map(|d| d.message)
            .collect()
    }

    fn lower(s: &str) -> TokenKind {
        Lower(s.to_string())
    }

    #[test]
    fn raw_strings_take_everything_up_to_the_next_backquote() {
        let text_of = |src: &str| match kinds(src).first() {
            Some(Str(parts)) => match parts.as_slice() {
                [StrTok::Raw { text, .. }] => text.clone(),
                other => panic!("not a raw string: {other:?}"),
            },
            other => panic!("not a string: {other:?}"),
        };
        assert_eq!(text_of("`plain`"), "plain");
        assert_eq!(text_of("``"), "");
        assert_eq!(
            text_of(r#"`a\nb {c} "d" 'e' // f`"#),
            r#"a\nb {c} "d" 'e' // f"#
        );
        assert_eq!(text_of("`one\n  two\n`"), "one\n  two\n");
        assert_eq!(text_of("`h\u{e9}`"), "h\u{e9}");
        // The line breaks inside are not statement ends, and what follows is.
        assert_eq!(kinds("a = `x\ny`\nb").len(), kinds("a = \"x y\"\nb").len());
        // Two raw strings side by side are two tokens.
        assert_eq!(kinds("`a``b`").len(), 3);
    }

    #[test]
    fn a_raw_string_without_an_end_is_one_error() {
        assert_eq!(
            errors("x = `open\nmore\n\"text\""),
            vec!["this raw string is never closed"]
        );
        // The lines after it are read as usual.
        assert_eq!(errors("x = `open\ny = 'ab'").len(), 2);
        assert!(lex(FileId(0), "`open").unclosed_raw);
        assert!(!lex(FileId(0), "`closed`").unclosed_raw);
        assert!(!lex(FileId(0), "\"open").unclosed_raw);
    }

    #[test]
    fn names_and_keywords() {
        assert_eq!(
            kinds("fn main Point _x _ self"),
            vec![
                Fn,
                lower("main"),
                Upper("Point".into()),
                lower("_x"),
                Underscore,
                lower("self"),
                Eof
            ]
        );
    }

    #[test]
    fn numbers() {
        assert_eq!(
            kinds("42 1_000 0xff 0b101"),
            vec![Int(42), Int(1000), Int(255), Int(5), Eof]
        );
        assert_eq!(
            kinds("3.5 1e3 2.5e-3"),
            vec![Float(3.5), Float(1000.0), Float(0.0025), Eof]
        );
        // A method call on an integer is not a float.
        assert_eq!(kinds("1.max"), vec![Int(1), Dot, lower("max"), Eof]);
        assert_eq!(kinds("9223372036854775808"), vec![Int(1 << 63), Eof]);
    }

    #[test]
    fn tuple_fields_are_not_floats() {
        assert_eq!(
            kinds("p.0.1"),
            vec![lower("p"), Dot, Int(0), Dot, Int(1), Eof]
        );
    }

    #[test]
    fn characters() {
        assert_eq!(
            kinds("'a' '\\n' '\\'' '{' 'é'"),
            vec![Char(97), Char(10), Char(39), Char(123), Char(233), Eof]
        );
    }

    #[test]
    fn operators_take_the_longest_match() {
        assert_eq!(
            kinds("a..=b -> => == != <= >= << >> += .."),
            vec![
                lower("a"),
                DotDotEq,
                lower("b"),
                Arrow,
                FatArrow,
                EqEq,
                NotEq,
                LtEq,
                GtEq,
                Shl,
                Shr,
                PlusEq,
                DotDot,
                Eof
            ]
        );
    }

    #[test]
    fn string_with_interpolation() {
        let toks = kinds(r#""a{x + 1}b\n""#);
        let Str(parts) = &toks[0] else {
            panic!("not a string: {toks:?}")
        };
        assert_eq!(parts.len(), 3);
        match &parts[0] {
            StrTok::Lit { raw, value, .. } => {
                assert_eq!(raw, "a");
                assert_eq!(value, b"a");
            }
            other => panic!("{other:?}"),
        }
        match &parts[1] {
            StrTok::Interp { tokens, .. } => {
                let k: Vec<_> = tokens.iter().map(|t| t.kind.clone()).collect();
                assert_eq!(k, vec![lower("x"), Plus, Int(1), Eof]);
            }
            other => panic!("{other:?}"),
        }
        match &parts[2] {
            StrTok::Lit { raw, value, .. } => {
                assert_eq!(raw, "b\\n");
                assert_eq!(value, b"b\n");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn nested_strings_and_braces_in_interpolation() {
        let toks = kinds(r#""{m["k"]} {f(fn() { 1 })}""#);
        let Str(parts) = &toks[0] else { panic!() };
        assert_eq!(parts.len(), 3);
        assert!(matches!(&parts[0], StrTok::Interp { tokens, .. } if tokens.len() == 5));
        assert!(matches!(&parts[2], StrTok::Interp { tokens, .. } if tokens.len() == 10));
    }

    #[test]
    fn escapes() {
        let toks = kinds(r#""\x41\u{e9}\{\}\\\"""#);
        let Str(parts) = &toks[0] else { panic!() };
        let StrTok::Lit { value, .. } = &parts[0] else {
            panic!()
        };
        assert_eq!(value, &[0x41, 0xc3, 0xa9, b'{', b'}', b'\\', b'"']);
    }

    #[test]
    fn newlines_end_statements() {
        assert_eq!(
            kinds("a\nb\n\n\nc\n"),
            vec![
                lower("a"),
                Newline,
                lower("b"),
                Newline,
                lower("c"),
                Newline,
                Eof
            ]
        );
    }

    #[test]
    fn newlines_inside_parens_and_brackets_are_dropped() {
        assert_eq!(
            kinds("f(\n a,\n b\n)\n[1,\n2]"),
            vec![
                lower("f"),
                LParen,
                lower("a"),
                Comma,
                lower("b"),
                RParen,
                Newline,
                LBracket,
                Int(1),
                Comma,
                Int(2),
                RBracket,
                Eof
            ]
        );
    }

    #[test]
    fn newlines_in_a_block_inside_parens_count() {
        assert_eq!(
            kinds("f(fn() {\n a\n b\n})"),
            vec![
                lower("f"),
                LParen,
                Fn,
                LParen,
                RParen,
                LBrace,
                lower("a"),
                Newline,
                lower("b"),
                Newline,
                RBrace,
                RParen,
                Eof
            ]
        );
    }

    #[test]
    fn operator_at_line_end_or_start_continues() {
        assert_eq!(kinds("a +\n b"), vec![lower("a"), Plus, lower("b"), Eof]);
        assert_eq!(kinds("a\n + b"), vec![lower("a"), Plus, lower("b"), Eof]);
        assert_eq!(
            kinds("a\n .b()\n .c"),
            vec![
                lower("a"),
                Dot,
                lower("b"),
                LParen,
                RParen,
                Dot,
                lower("c"),
                Eof
            ]
        );
        assert_eq!(
            kinds("x\n and y\n or z"),
            vec![lower("x"), And, lower("y"), Or, lower("z"), Eof]
        );
    }

    #[test]
    fn a_leading_minus_starts_a_new_statement() {
        assert_eq!(
            kinds("a\n-b"),
            vec![lower("a"), Newline, Minus, lower("b"), Eof]
        );
        assert_eq!(
            kinds("a\n(b)"),
            vec![lower("a"), Newline, LParen, lower("b"), RParen, Eof]
        );
    }

    #[test]
    fn else_on_the_next_line_continues() {
        assert_eq!(kinds("}\nelse {"), vec![RBrace, Else, LBrace, Eof]);
    }

    #[test]
    fn return_then_newline_ends_the_statement() {
        assert_eq!(kinds("return\nx"), vec![Return, Newline, lower("x"), Eof]);
    }

    #[test]
    fn comments_are_collected() {
        let lexed = lex(FileId(0), "a // one\n// two\nb");
        let texts: Vec<_> = lexed.comments.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(texts, vec!["// one", "// two"]);
        let k: Vec<_> = lexed.tokens.into_iter().map(|t| t.kind).collect();
        assert_eq!(k, vec![lower("a"), Newline, lower("b"), Eof]);
    }

    #[test]
    fn reports_bad_input() {
        assert_eq!(errors("\"abc"), vec!["this string is never closed"]);
        assert_eq!(
            errors("\"a{b"),
            vec!["this `{` in a string is never closed"]
        );
        assert_eq!(errors("\"\\q\""), vec!["unknown escape `\\q`"]);
        assert_eq!(
            errors("'ab'"),
            vec!["a character literal holds exactly one character"]
        );
        assert_eq!(errors("''"), vec!["empty character literal"]);
        assert_eq!(errors("12ab"), vec!["invalid number"]);
        assert_eq!(errors("0x"), vec!["this number has no digits"]);
        assert_eq!(
            errors("99999999999999999999"),
            vec!["integer literal is too large"]
        );
        assert_eq!(
            errors("a && b || !c"),
            vec![
                "`&&` is not an operator in Tarn",
                "`||` is not an operator in Tarn",
                "`!` is not an operator in Tarn"
            ]
        );
        assert_eq!(errors("x++\n"), vec!["Tarn has no `++` operator"]);
        assert_eq!(errors("a; b"), vec!["Tarn does not use semicolons"]);
        assert_eq!(errors("a # b"), vec!["unexpected character `#`"]);
        assert_eq!(errors("\"{}\""), vec!["empty interpolation"]);
    }

    #[test]
    fn recovers_after_bad_operators() {
        let lexed = lex(FileId(0), "a && b");
        let k: Vec<_> = lexed.tokens.into_iter().map(|t| t.kind).collect();
        assert_eq!(k, vec![lower("a"), And, lower("b"), Eof]);
    }

    #[test]
    fn never_panics_on_odd_bytes() {
        for src in [
            "\"\\",
            "'",
            "'\\",
            "\"\\u{",
            "\"\\x4",
            "0b",
            "1e",
            "é",
            "\"{\"{\"{",
            "'\\u{110000}'",
        ] {
            let _ = lex(FileId(0), src);
        }
    }
}
