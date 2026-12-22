//! A generator of random programs that are valid by the grammar of
//! docs/SPEC.md section 2.
//!
//! The programs are syntactically valid only: names are not declared and
//! types do not match. That is what the parser and formatter tests need.
//! The layout is deliberately untidy (odd spacing, optional line breaks,
//! comments, blank lines), so that the formatter has work to do.

use super::Rng;

const NAMES: &[&str] = &[
    "a",
    "b",
    "c",
    "n",
    "x",
    "y",
    "count",
    "total",
    "items",
    "name",
    "value",
    "acc",
    "idx",
    "line_no",
    "x1",
    "is_ready",
    "first_long_identifier_name",
    "another_quite_long_name",
    "w",
    "out",
];
const TYPES: &[&str] = &[
    "Int", "Str", "Bool", "Float", "T", "Point", "Shape", "World",
];
const VARIANTS: &[&str] = &["None", "Red", "Empty", "Leaf"];
const CTORS: &[&str] = &["Some", "Ok", "Err", "Circle", "Node", "Point"];
const WORDS: &[&str] = &[
    "note",
    "todo",
    "check this",
    "the total",
    "x",
    "why",
    "see below",
    "1 + 2",
];

pub struct Gen {
    r: Rng,
    /// Above zero inside a string interpolation, where no line break may
    /// appear.
    flat: u32,
    /// Limits the size of one program.
    fuel: i32,
    /// How many expressions and blocks enclose the one being written. The
    /// parser refuses code nested more than 100 levels deep (SPEC 16), so the
    /// generator stays well below that.
    level: u32,
    indent: usize,
}

const MAX_LEVEL: u32 = 14;

/// A random valid program.
pub fn program(seed: u64) -> String {
    let mut g = Gen {
        r: Rng::new(seed),
        flat: 0,
        fuel: 0,
        level: 0,
        indent: 0,
    };
    g.fuel = if g.r.chance(10) {
        g.r.range(150, 400)
    } else {
        g.r.range(5, 150)
    } as i32;
    let mut out = String::new();
    if g.r.chance(20) {
        out.push_str(&g.comment());
        out.push('\n');
    }
    let n = g.r.range(0, 6);
    for _ in 0..n {
        g.blank_lines(&mut out);
        if g.r.chance(15) {
            out.push_str(&g.comment());
            out.push('\n');
        }
        let item = g.item();
        out.push_str(&item);
        if g.r.chance(8) {
            out.push(' ');
            out.push_str(&g.comment());
        }
        out.push('\n');
    }
    if g.r.chance(10) {
        out.push_str(&g.comment());
        if g.r.chance(50) {
            out.push('\n');
        }
    }
    out
}

impl Gen {
    fn name(&mut self) -> String {
        self.r.pick(NAMES).to_string()
    }

    fn sp(&mut self) -> &'static str {
        if self.r.chance(8) { "  " } else { " " }
    }

    /// Nothing, or a space.
    fn opt_sp(&mut self) -> &'static str {
        if self.r.chance(15) { " " } else { "" }
    }

    /// A line break where the lexer ignores one, or nothing.
    fn brk(&mut self) -> String {
        if self.flat == 0 && self.r.chance(6) {
            format!("\n{}", " ".repeat(self.indent + self.r.range(0, 6)))
        } else {
            String::new()
        }
    }

    fn pad(&self) -> String {
        " ".repeat(self.indent)
    }

    fn comment(&mut self) -> String {
        if self.r.chance(10) {
            "//".to_string()
        } else {
            format!("// {}", self.r.pick(WORDS))
        }
    }

    fn blank_lines(&mut self, out: &mut String) {
        if self.r.chance(25) {
            for _ in 0..self.r.range(1, 3) {
                out.push('\n');
            }
        }
    }

    fn spend(&mut self) -> bool {
        self.fuel -= 1;
        self.fuel > 0
    }

    // ----- items ------------------------------------------------------------

    fn item(&mut self) -> String {
        let public = if self.r.chance(25) { "pub " } else { "" };
        match self.r.below(12) {
            0 => {
                let path = if self.r.chance(50) {
                    "std.json"
                } else {
                    "util"
                };
                if self.r.chance(40) {
                    let names = ["Value", "parse", "Text", "split"];
                    let k = self.r.range(1, 3);
                    let list: Vec<&str> = (0..k).map(|_| *self.r.pick(&names)).collect();
                    format!("use {path}.{{{}}}", list.join(","))
                } else {
                    format!("use {path}")
                }
            }
            1 | 2 => {
                let generics = self.type_params();
                let n = self.r.range(0, 4);
                let mut body = String::new();
                let one_line = self.r.chance(25);
                for i in 0..n {
                    let vis = if self.r.chance(30) { "pub " } else { "" };
                    let var = if self.r.chance(30) { "var " } else { "" };
                    let field = format!(
                        "{vis}{var}{}{}:{}{}",
                        self.name(),
                        self.opt_sp(),
                        self.opt_sp(),
                        self.ty(0)
                    );
                    if one_line {
                        if i > 0 {
                            body.push_str(", ");
                        }
                        body.push_str(&field);
                    } else {
                        body.push_str(&format!("\n  {field}"));
                        if self.r.chance(15) {
                            body.push(',');
                        }
                        if self.r.chance(12) {
                            body.push(' ');
                            body.push_str(&self.comment());
                        }
                    }
                }
                if !one_line {
                    if self.r.chance(8) {
                        body.push_str(&format!("\n  {}", self.comment()));
                    }
                    body.push('\n');
                }
                format!(
                    "{public}struct {}{generics} {{{body}}}",
                    self.r.pick(&["Point", "Stack", "Account"])
                )
            }
            3 | 4 => {
                let generics = self.type_params();
                let n = self.r.range(0, 4);
                let mut body = String::new();
                let one_line = self.r.chance(25);
                for i in 0..n {
                    let mut v = self
                        .r
                        .pick(&["Red", "Circle", "Leaf", "Node", "Empty"])
                        .to_string();
                    if self.r.chance(50) {
                        let k = self.r.range(1, 3);
                        let fields: Vec<String> = (0..k)
                            .map(|_| {
                                if self.r.chance(40) {
                                    format!("{}: {}", self.name(), self.ty(0))
                                } else {
                                    self.ty(0)
                                }
                            })
                            .collect();
                        v.push_str(&format!("({})", fields.join(", ")));
                    }
                    if one_line {
                        if i > 0 {
                            body.push_str(", ");
                        }
                        body.push_str(&v);
                    } else {
                        body.push_str(&format!("\n  {v}"));
                        if self.r.chance(12) {
                            body.push(' ');
                            body.push_str(&self.comment());
                        }
                    }
                }
                if !one_line {
                    body.push('\n');
                }
                format!(
                    "{public}enum {}{generics} {{{body}}}",
                    self.r.pick(&["Shape", "Color", "Tree"])
                )
            }
            5 => {
                let ty = if self.r.chance(40) {
                    format!(": {}", self.ty(0))
                } else {
                    String::new()
                };
                format!("{public}let {}{ty} = {}", self.name(), self.expr(0))
            }
            6 => {
                let body = self.block();
                format!(
                    "test \"{}\" {body}",
                    self.r.pick(&["it works", "adds numbers", "empty input"])
                )
            }
            _ => {
                let owner = if self.r.chance(30) {
                    format!(
                        "{}{}.",
                        self.r.pick(&["Point", "Stack", "Shape"]),
                        self.type_params()
                    )
                } else {
                    String::new()
                };
                let generics = if owner.is_empty() {
                    self.type_params()
                } else {
                    String::new()
                };
                let mut params: Vec<String> = Vec::new();
                if !owner.is_empty() && self.r.chance(80) {
                    params.push("self".to_string());
                }
                for _ in 0..self.r.range(0, 4) {
                    params.push(format!("{}:{}{}", self.name(), self.opt_sp(), self.ty(0)));
                }
                let params = self.listing(&params);
                let ret = if self.r.chance(60) {
                    format!(" -> {}", self.ty(0))
                } else {
                    String::new()
                };
                let body = if self.r.chance(30) {
                    format!("{}=>{}{}", self.sp(), self.sp(), self.expr(0))
                } else {
                    format!(" {}", self.block())
                };
                format!(
                    "{public}fn {owner}{}{generics}({params}){ret}{body}",
                    self.name()
                )
            }
        }
    }

    fn type_params(&mut self) -> String {
        match self.r.below(10) {
            0 | 1 => "[T]".to_string(),
            2 => "[K, V]".to_string(),
            _ => String::new(),
        }
    }

    /// The inside of a bracketed list, with optional line breaks and an
    /// optional trailing comma.
    fn listing(&mut self, items: &[String]) -> String {
        if items.is_empty() {
            return self.brk();
        }
        let multiline = self.flat == 0 && self.r.chance(12);
        let mut out = String::new();
        for (i, item) in items.iter().enumerate() {
            if multiline {
                out.push_str(&format!("\n{}  ", self.pad()));
            } else if i > 0 {
                out.push_str(self.sp());
                out.push_str(&self.brk());
            }
            out.push_str(item);
            // Always between elements; sometimes after the last one.
            if i + 1 < items.len() || self.r.chance(15) {
                out.push(',');
            }
            if multiline && self.r.chance(15) {
                out.push(' ');
                out.push_str(&self.comment());
            }
        }
        if multiline {
            out.push_str(&format!("\n{}", self.pad()));
        }
        out
    }

    // ----- types and patterns -----------------------------------------------

    fn ty(&mut self, depth: u32) -> String {
        if depth >= 3 || !self.spend() {
            return self.r.pick(TYPES).to_string();
        }
        match self.r.below(16) {
            0 => format!("List[{}]", self.ty(depth + 1)),
            1 => format!(
                "Map[{},{}{}]",
                self.ty(depth + 1),
                self.opt_sp(),
                self.ty(depth + 1)
            ),
            2 => format!("Result[{}, {}]", self.ty(depth + 1), self.ty(depth + 1)),
            3 => {
                let inner = self.ty(depth + 1);
                // `fn() -> T?` gives the `?` to `T`, so an optional function
                // type needs parentheses.
                if inner.starts_with("fn") {
                    format!("({inner})?")
                } else {
                    format!("{inner}?")
                }
            }
            4 => format!("({}, {})", self.ty(depth + 1), self.ty(depth + 1)),
            5 => "()".to_string(),
            6 => {
                let n = self.r.range(0, 2);
                let params: Vec<String> = (0..n).map(|_| self.ty(depth + 1)).collect();
                if self.r.chance(70) {
                    format!("fn({}) -> {}", params.join(", "), self.ty(depth + 1))
                } else {
                    format!("fn({})", params.join(", "))
                }
            }
            7 => "json.Value".to_string(),
            _ => self.r.pick(TYPES).to_string(),
        }
    }

    fn pattern(&mut self, depth: u32) -> String {
        if self.r.chance(10) && depth < 2 {
            let n = self.r.range(2, 3);
            let alts: Vec<String> = (0..n).map(|_| self.pattern_alt(depth + 1)).collect();
            return alts.join(" | ");
        }
        self.pattern_alt(depth)
    }

    fn pattern_alt(&mut self, depth: u32) -> String {
        let leaf = depth >= 3 || !self.spend();
        match self.r.below(if leaf { 9 } else { 13 }) {
            0 => "_".to_string(),
            1 | 2 => self.name(),
            3 => self.r.range(0, 300).to_string(),
            4 => format!("-{}", self.r.range(1, 99)),
            5 => self.r.pick(&["'a'", "'\\n'", "'0'", "'\\''"]).to_string(),
            6 => self
                .r
                .pick(&["\"\"", "\"yes\"", "\"a b\"", "\"q\\\"\""])
                .to_string(),
            7 => self.r.pick(&["true", "false"]).to_string(),
            8 => self.r.pick(VARIANTS).to_string(),
            9 | 10 => {
                let n = self.r.range(1, 2);
                let args: Vec<String> = (0..n).map(|_| self.pattern(depth + 1)).collect();
                let qualifier = self.r.pick(&["", "", "Shape.", "geo.Shape."]);
                format!("{qualifier}{}({})", self.r.pick(CTORS), args.join(", "))
            }
            11 => format!("Color.{}", self.r.pick(VARIANTS)),
            _ => {
                let n = self.r.range(2, 3);
                let items: Vec<String> = (0..n).map(|_| self.pattern(depth + 1)).collect();
                format!("({})", items.join(", "))
            }
        }
    }

    // ----- expressions --------------------------------------------------------

    pub fn expr(&mut self, depth: u32) -> String {
        if self.level >= MAX_LEVEL || self.fuel <= 0 {
            return self.name();
        }
        self.level += 1;
        let n = if self.r.chance(8) {
            self.r.range(2, 3)
        } else {
            1
        };
        let parts: Vec<String> = (0..n).map(|_| self.and_expr(depth)).collect();
        let out = self.join_ops(&parts, &["or"]);
        self.level -= 1;
        out
    }

    fn and_expr(&mut self, depth: u32) -> String {
        let n = if self.r.chance(8) {
            self.r.range(2, 3)
        } else {
            1
        };
        let parts: Vec<String> = (0..n).map(|_| self.not_expr(depth)).collect();
        self.join_ops(&parts, &["and"])
    }

    fn not_expr(&mut self, depth: u32) -> String {
        if self.r.chance(6) && depth < 6 {
            return format!("not {}", self.not_expr(depth + 1));
        }
        let lhs = self.arith(depth);
        if self.r.chance(15) {
            let op = *self.r.pick(&["==", "!=", "<", "<=", ">", ">="]);
            let rhs = self.arith(depth);
            return self.join_ops(&[lhs, rhs], &[op]);
        }
        lhs
    }

    fn arith(&mut self, depth: u32) -> String {
        let n = match self.r.below(20) {
            0..=13 => 1,
            14..=17 => 2,
            18 => 3,
            _ => self.r.range(4, 9),
        };
        let parts: Vec<String> = (0..n).map(|_| self.unary(depth)).collect();
        self.join_ops(
            &parts,
            &["+", "-", "*", "/", "%", "+", "-", "&", "|", "^", "<<", ">>"],
        )
    }

    /// Joins operands with operators drawn from `ops`, with line breaks where
    /// the lexer ignores them: after any operator, and before any but `-`.
    fn join_ops(&mut self, parts: &[String], ops: &[&str]) -> String {
        let mut out = parts[0].clone();
        for p in &parts[1..] {
            let op = *self.r.pick(ops);
            if op != "-" {
                out.push_str(&self.brk());
            }
            out.push_str(self.sp());
            out.push_str(op);
            let b = self.brk();
            if b.is_empty() {
                // `a -b` is fine, but keep `- -b` apart from `--b`.
                out.push(' ');
            } else {
                out.push_str(&b);
            }
            out.push_str(p);
        }
        out
    }

    fn unary(&mut self, depth: u32) -> String {
        if depth >= 6 {
            return self.postfix(depth);
        }
        match self.r.below(40) {
            0 | 1 => {
                let inner = self.unary(depth + 1);
                if inner.starts_with('-') {
                    format!("- {inner}")
                } else {
                    format!("-{inner}")
                }
            }
            2 => format!("~{}", self.unary(depth + 1)),
            _ => self.postfix(depth),
        }
    }

    fn postfix(&mut self, depth: u32) -> String {
        let (mut out, suffixable) = self.atom(depth);
        if !suffixable {
            return out;
        }
        let n = match self.r.below(10) {
            0..=4 => 0,
            5..=7 => 1,
            8 => 2,
            _ => self.r.range(3, 6),
        };
        for i in 0..n {
            // `Name[` starts type arguments (SPEC 2, `primary`), so a bare
            // upper-case name cannot be indexed.
            let bare_type_name = i == 0 && out.chars().all(|c| c.is_ascii_alphanumeric());
            let upper = out.starts_with(|c: char| c.is_ascii_uppercase());
            let choice = self.r.below(12);
            match if bare_type_name && upper && choice == 8 {
                0
            } else {
                choice
            } {
                0..=2 => {
                    out.push_str(&self.brk());
                    out.push_str(&format!(".{}", self.name()));
                }
                3..=6 => {
                    out.push_str(&self.brk());
                    out.push_str(&format!(".{}({})", self.name(), self.args(depth)));
                }
                7 => out.push_str(&format!("({})", self.args(depth))),
                8 => out.push_str(&format!("[{}]", self.expr(depth + 1))),
                9 => out.push('?'),
                10 => out.push_str(&format!(".{}", self.r.range(0, 2))),
                _ => out.push_str(&format!(".{}", self.r.pick(CTORS))),
            }
        }
        out
    }

    fn args(&mut self, depth: u32) -> String {
        let n = match self.r.below(10) {
            0..=2 => 0,
            3..=6 => 1,
            7 | 8 => 2,
            _ => self.r.range(3, 5),
        };
        let named = self.r.chance(15);
        let items: Vec<String> = (0..n)
            .map(|_| {
                let value = if self.r.chance(12) {
                    self.lambda(depth + 1)
                } else {
                    self.expr(depth + 1)
                };
                if named {
                    format!("{}: {value}", self.name())
                } else {
                    value
                }
            })
            .collect();
        self.listing(&items)
    }

    /// A primary expression, and whether a postfix operator may follow it.
    /// (After a number, `.name` would be read as part of the number.)
    fn atom(&mut self, depth: u32) -> (String, bool) {
        if depth >= 5 || !self.spend() {
            return match self.r.below(6) {
                0 => (self.r.range(0, 1000).to_string(), false),
                1 => (self.string(depth), true),
                2 => (self.raw_string(), true),
                _ => (self.name(), true),
            };
        }
        match self.r.below(40) {
            0..=3 => (self.r.range(0, 100_000).to_string(), false),
            4 => (
                self.r
                    .pick(&["0xFF", "0b1010", "0", "9223372036854775807"])
                    .to_string(),
                false,
            ),
            5 => (
                self.r
                    .pick(&["1.5", "0.25", "3.0e8", "2.5e-3", "100.0"])
                    .to_string(),
                false,
            ),
            6 => (
                self.r
                    .pick(&["'a'", "'\\n'", "' '", "'\\\\'", "'\\x41'"])
                    .to_string(),
                false,
            ),
            7..=10 => (self.string(depth), true),
            11 => (self.r.pick(&["true", "false"]).to_string(), false),
            12..=19 => (self.name(), true),
            20 => (self.r.pick(VARIANTS).to_string(), true),
            21 | 22 => (
                format!("{}({})", self.r.pick(CTORS), self.args(depth)),
                true,
            ),
            23 => (format!("Stack[{}].new()", self.ty(1)), true),
            24 => ("()".to_string(), false),
            25 | 26 => (format!("({})", self.expr(depth + 1)), true),
            27 => {
                let n = self.r.range(2, 3);
                let items: Vec<String> = (0..n).map(|_| self.expr(depth + 1)).collect();
                (format!("({})", self.listing(&items)), true)
            }
            28..=30 => {
                let n = self.r.range(0, 5);
                let items: Vec<String> = (0..n).map(|_| self.expr(depth + 1)).collect();
                (format!("[{}]", self.listing(&items)), true)
            }
            31 => {
                let n = self.r.range(0, 3);
                if n == 0 {
                    return ("[:]".to_string(), true);
                }
                let items: Vec<String> = (0..n)
                    .map(|_| {
                        format!(
                            "{}:{}{}",
                            self.expr(depth + 1),
                            self.opt_sp(),
                            self.expr(depth + 1)
                        )
                    })
                    .collect();
                (format!("[{}]", self.listing(&items)), true)
            }
            32 | 33 => (self.if_expr(depth), false),
            34 | 35 => (self.match_expr(depth), false),
            // In parentheses: a bare lambda body would swallow whatever
            // operator follows it.
            _ => (format!("({})", self.lambda(depth)), true),
        }
    }

    /// A raw string. Whatever is in it must come out of the formatter
    /// unchanged, also spaces at the ends of its lines.
    fn raw_string(&mut self) -> String {
        let mut s = String::from("`");
        for _ in 0..self.r.range(0, 4) {
            s.push_str(self.r.pick(&[
                "a",
                "raw",
                " ",
                "  ",
                "\\n",
                "\\",
                "{x}",
                "{",
                "}",
                "\"",
                "'",
                "// no comment",
                "\n",
                " \n",
                "\n  ",
                "\n\n",
                "\t",
                "(",
                "]",
                "\u{e9}",
                ";",
            ]));
        }
        s.push('`');
        s
    }

    fn string(&mut self, depth: u32) -> String {
        let mut s = String::from("\"");
        for _ in 0..self.r.range(0, 4) {
            match self.r.below(12) {
                0..=5 => s.push_str(
                    self.r
                        .pick(&["a", "hello", " ", "x = ", "100%", ": ", "it's", "//", "} "]),
                ),
                6 => s.push_str(self.r.pick(&[
                    "\\n", "\\t", "\\\"", "\\\\", "\\{", "\\}", "\\x7f", "\\u{e9}",
                ])),
                _ => {
                    self.flat += 1;
                    let inner = self.expr(depth + 2);
                    self.flat -= 1;
                    s.push_str(&format!("{{{}{inner}{}}}", self.opt_sp(), self.opt_sp()));
                }
            }
        }
        s.push('"');
        s
    }

    fn cond(&mut self, depth: u32) -> String {
        if self.r.chance(15) {
            format!("let {} = {}", self.pattern(0), self.expr(depth + 1))
        } else {
            self.expr(depth + 1)
        }
    }

    fn if_expr(&mut self, depth: u32) -> String {
        let mut out = format!("if {} {}", self.cond(depth), self.body(depth));
        while self.r.chance(20) {
            let b = self.brk();
            out.push_str(&format!(
                "{b} else if {} {}",
                self.cond(depth),
                self.body(depth)
            ));
        }
        if self.r.chance(75) {
            let b = self.brk();
            out.push_str(&format!("{b} else {}", self.body(depth)));
        }
        out
    }

    /// A block: often a single expression on one line, sometimes several
    /// statements.
    fn body(&mut self, depth: u32) -> String {
        if self.flat > 0 || self.r.chance(60) {
            if self.r.chance(8) {
                return "{}".to_string();
            }
            return format!(
                "{{{}{}{}}}",
                self.opt_sp(),
                self.expr(depth + 1),
                self.opt_sp()
            );
        }
        self.block()
    }

    fn match_expr(&mut self, depth: u32) -> String {
        let scrutinee = self.expr(depth + 1);
        let n = self.r.range(0, 4);
        let mut out = format!("match {scrutinee} {{");
        if self.flat > 0 {
            let arms: Vec<String> = (0..n).map(|_| self.arm(depth)).collect();
            if !arms.is_empty() {
                out.push_str(&format!(" {} ", arms.join(", ")));
            }
            out.push('}');
            return out;
        }
        self.indent += 2;
        for _ in 0..n {
            if self.r.chance(10) {
                out.push_str(&format!("\n{}{}", self.pad(), self.comment()));
            }
            let arm = self.arm(depth);
            out.push_str(&format!("\n{}{arm}", self.pad()));
            if self.r.chance(15) {
                out.push(',');
            }
            if self.r.chance(10) {
                out.push(' ');
                out.push_str(&self.comment());
            }
        }
        self.indent -= 2;
        out.push_str(&format!("\n{}}}", self.pad()));
        out
    }

    fn arm(&mut self, depth: u32) -> String {
        let pat = self.pattern(0);
        let guard = if self.r.chance(15) {
            format!(" if {}", self.expr(depth + 1))
        } else {
            String::new()
        };
        let body = if self.r.chance(20) {
            self.body(depth)
        } else {
            self.expr(depth + 1)
        };
        format!("{pat}{guard}{}=>{}{body}", self.sp(), self.sp())
    }

    fn lambda(&mut self, depth: u32) -> String {
        let n = self.r.range(0, 3);
        let typed = self.r.chance(30);
        let params: Vec<String> = (0..n)
            .map(|_| {
                if typed {
                    format!("{}: {}", self.name(), self.ty(1))
                } else {
                    self.name()
                }
            })
            .collect();
        let ret = if typed && self.r.chance(50) {
            format!(" -> {}", self.ty(1))
        } else {
            String::new()
        };
        let body = if self.r.chance(60) {
            format!("{}=>{}{}", self.sp(), self.sp(), self.expr(depth + 1))
        } else {
            format!(" {}", self.body(depth))
        };
        format!("fn({}){ret}{body}", params.join(", "))
    }

    // ----- statements ---------------------------------------------------------

    /// A block of statements over several lines.
    fn block(&mut self) -> String {
        if self.flat > 0 || self.level >= MAX_LEVEL {
            return "{}".to_string();
        }
        let n = if self.spend() { self.r.range(0, 5) } else { 0 };
        if n == 0 && self.r.chance(70) {
            return "{}".to_string();
        }
        self.level += 1;
        self.indent += 2;
        let mut out = String::from("{");
        if self.r.chance(6) {
            out.push(' ');
            out.push_str(&self.comment());
        }
        for _ in 0..n {
            out.push('\n');
            self.blank_lines(&mut out);
            if self.r.chance(10) {
                out.push_str(&format!("{}{}\n", self.pad(), self.comment()));
            }
            let stmt = self.stmt();
            out.push_str(&format!("{}{stmt}", self.pad()));
            if self.r.chance(10) {
                out.push(' ');
                out.push_str(&self.comment());
            }
        }
        if self.r.chance(8) {
            out.push_str(&format!("\n{}{}", self.pad(), self.comment()));
        }
        self.indent -= 2;
        self.level -= 1;
        out.push_str(&format!("\n{}}}", self.pad()));
        out
    }

    fn stmt(&mut self) -> String {
        match self.r.below(30) {
            0..=5 => {
                let ty = if self.r.chance(25) {
                    format!(": {}", self.ty(0))
                } else {
                    String::new()
                };
                let pat = if self.r.chance(70) {
                    self.name()
                } else {
                    self.pattern(0)
                };
                let tail = if self.r.chance(10) {
                    format!(
                        " else {{ {} }}",
                        self.r.pick(&["return", "break", "continue", "return 0"])
                    )
                } else {
                    String::new()
                };
                let value = if tail.is_empty() && self.r.chance(8) {
                    self.lambda(0)
                } else {
                    self.expr(0)
                };
                format!("let {pat}{ty}{}={}{value}{tail}", self.sp(), self.sp())
            }
            6 | 7 => {
                let ty = if self.r.chance(25) {
                    format!(": {}", self.ty(0))
                } else {
                    String::new()
                };
                format!("var {}{ty} = {}", self.name(), self.expr(0))
            }
            8..=10 => {
                let mut target = self.name();
                for _ in 0..self.r.range(0, 2) {
                    if self.r.chance(60) {
                        target.push_str(&format!(".{}", self.name()));
                    } else {
                        target.push_str(&format!("[{}]", self.expr(2)));
                    }
                }
                let op = *self.r.pick(&["=", "=", "+=", "-=", "*=", "/=", "%="]);
                format!("{target}{}{op}{}{}", self.sp(), self.sp(), self.expr(0))
            }
            11 | 12 => format!("while {} {}", self.cond(0), self.block()),
            13 | 14 => {
                let pat = if self.r.chance(70) {
                    self.name()
                } else {
                    self.pattern(0)
                };
                let iter = self.arith(1);
                let range = match self.r.below(4) {
                    0 => format!("..{}", self.arith(1)),
                    1 => format!("{}..={}{}", self.opt_sp(), self.opt_sp(), self.arith(1)),
                    _ => String::new(),
                };
                format!("for {pat} in {iter}{range} {}", self.block())
            }
            15 => "break".to_string(),
            16 => "continue".to_string(),
            17 => "return".to_string(),
            18 | 19 => format!("return {}", self.expr(0)),
            20 => {
                let message = if self.r.chance(40) {
                    format!(", {}", self.string(3))
                } else {
                    String::new()
                };
                format!("assert {}{message}", self.expr(0))
            }
            21 | 22 => {
                let mut out = format!("if {} {}", self.cond(0), self.block());
                while self.r.chance(25) {
                    let b = self.brk();
                    out.push_str(&format!("{b} else if {} {}", self.cond(0), self.block()));
                }
                if self.r.chance(40) {
                    let b = self.brk();
                    out.push_str(&format!("{b} else {}", self.block()));
                }
                out
            }
            23 | 24 => self.match_expr(0),
            _ => {
                // A call, so that the statement starts with a name.
                let mut out = self.name();
                for _ in 0..self.r.range(0, 3) {
                    out.push_str(&self.brk());
                    out.push_str(&format!(".{}", self.name()));
                    if self.r.chance(60) {
                        out.push_str(&format!("({})", self.args(0)));
                    }
                }
                out.push_str(&format!("({})", self.args(0)));
                if self.r.chance(15) {
                    out.push('?');
                }
                out
            }
        }
    }
}
