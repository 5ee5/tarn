//! A generator of programs that the type checker accepts and that always
//! finish: the input for comparing the two backends.
//!
//! The programs are built type first: `expr(T)` writes an expression of
//! type `T` from the variables in scope. They may stop with a runtime
//! error (an overflow, an index out of bounds, a failed `unwrap`); the
//! backends must agree on those too. They finish because loops are short,
//! functions only call functions declared before them, and no list grows
//! inside a loop over a list. Strings are clipped wherever they are
//! bound, so that doubling one in a loop cannot use up the memory.
//!
//! The types of those programs are a fixed handful. A good share of them
//! are options, results and tuples, alone, inside each other, and as
//! elements of lists and fields of a struct, from two machine words to five:
//! the native backend keeps the small ones out of the heap
//! (`docs/VALUES.md`), and these programs are how that is compared with the
//! interpreter. Generic functions and types come from `generic.rs` and are
//! added to half of the programs.

use super::Rng;
use super::generic::Family;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum T {
    Int,
    Bool,
    Str,
    Float,
    Ints,
    Strs,
    OptInt,
    OptStr,
    Pair,
    Rec,
    Shape,
    Map,
    Fun,
    Res,
    /// `List[(Int, Str)]`
    Pairs,
    /// `(Int, Str)?`
    OptPair,
    /// `Int??`
    Opt2,
    /// `(Str, Int?, Float)`
    Trio,
    /// `Result[(Int, Str), Str]`
    ResPair,
    /// `(Int, Str, Int?, Str)`
    Wide,
    Hold,
}

use T::*;

const ALL: &[T] = &[
    Int, Int, Int, Bool, Str, Str, Float, Ints, Ints, Strs, OptInt, OptStr, Pair, Rec, Shape, Map,
    Fun, Res, Pairs, OptPair, Opt2, Trio, ResPair, Wide, Hold,
];

/// The types that `<` is defined for: all but functions and maps.
const ORDERED: &[T] = &[
    Int, Int, Str, Float, Ints, Strs, OptInt, OptStr, Pair, Rec, Shape, Bool, Res, Pairs, OptPair,
    Opt2, Trio, ResPair, Wide, Hold,
];

impl T {
    fn name(self) -> &'static str {
        match self {
            Int => "Int",
            Bool => "Bool",
            Str => "Str",
            Float => "Float",
            Ints => "List[Int]",
            Strs => "List[Str]",
            OptInt => "Int?",
            OptStr => "Str?",
            Pair => "(Int, Str)",
            Rec => "Rec",
            Shape => "Shape",
            Map => "Map[Str, Int]",
            Fun => "fn(Int) -> Int",
            Res => "Result[Int, Str]",
            Pairs => "List[(Int, Str)]",
            OptPair => "(Int, Str)?",
            Opt2 => "Int??",
            Trio => "(Str, Int?, Float)",
            ResPair => "Result[(Int, Str), Str]",
            Wide => "(Int, Str, Int?, Str)",
            Hold => "Hold",
        }
    }
}

struct Var {
    name: String,
    ty: T,
    /// Declared with `var`: lambdas cannot use it.
    mutable: bool,
    /// A `var` that the generated code must not assign: a loop counter.
    locked: bool,
    /// A list that is certainly a new object and has no other name: the
    /// only lists that may grow.
    fresh: bool,
}

struct Func {
    name: String,
    params: Vec<T>,
    ret: T,
}

const PRELUDE: &str = "\
struct Rec {
  var n: Int
  name: Str
  var items: List[Int]
}

enum Shape {
  Dot
  Circle(Int)
  Label(Str, Int)
}

struct Hold {
  var pair: (Int, Str)
  var opt: Str?
  var res: Result[Int, Str]
  var trio: (Str, Int?, Float)
}

// Always a new string: the text of a literal is not counted, and a mistake
// in counting shows only on a string that is.
fn clip(s: Str) -> Str {
  if s.len() > 60 {
    s.slice(0, 60)
  } else {
    s.slice(0, s.len())
  }
}

fn set_str(xs: List[Str], i: Int, s: Str) {
  if i < xs.len() {
    xs[i] = s
  }
}

fn set_pair(h: Hold, p: (Int, Str)) {
  h.pair = p
}

fn put_str(xs: List[Str], i: Int) -> Str {
  xs[i] = clip(\"put\")
  \"+\"
}

fn put_pair(xs: List[(Int, Str)], i: Int) -> Str {
  xs[i] = (i, clip(\"put\"))
  \"+\"
}

fn put_hold(h: Hold) -> Str {
  h.pair = (0, clip(\"put\"))
  \"+\"
}

fn join2(a: Str, b: Str) -> Str => a + b

struct Deep {
  var holds: List[Hold]
  var rows: List[List[Str]]
}

fn wipe(d: Deep) -> Int {
  d.holds = []
  d.rows = []
  0
}

fn wiped(d: Deep) -> Str {
  d.holds.clear()
  d.rows.clear()
  \"+\"
}

// Takes its argument away from where the caller read it, then uses it.
fn taken(s: Str, d: Deep) -> List[Str] {
  wipe(d)
  [s]
}

fn twice(x: Int) -> Int => x * 2

fn ok(n: Int) -> Result[Int, Str] => Ok(n)

fn err(s: Str) -> Result[Int, Str] => Err(s)

fn okp(p: (Int, Str)) -> Result[(Int, Str), Str] => Ok(p)

fn errp(s: Str) -> Result[(Int, Str), Str] => Err(s)

fn none() -> Int? => None

fn nobody() -> (Int, Str)? => None

fn adder(n: Int) -> fn(Int) -> Int => fn(x) => x + n

";

pub struct Typed {
    rng: Rng,
    vars: Vec<Var>,
    funcs: Vec<Func>,
    names: usize,
    list_loops: usize,
    loops: usize,
    in_lambda: bool,
    /// The type the function being written returns; `None` in `main`.
    ret: Option<T>,
    in_main: bool,
}

/// A program for the given seed.
pub fn program(seed: u64) -> String {
    let mut g = Typed {
        rng: Rng::new(seed),
        vars: Vec::new(),
        funcs: Vec::new(),
        names: 0,
        list_loops: 0,
        loops: 0,
        in_lambda: false,
        ret: None,
        in_main: false,
    };
    let mut out = String::from(PRELUDE);
    // Half of the programs also have generic functions that call each other
    // with types made of their own type parameters, or generic types that
    // contain each other so: polymorphic recursion, of the kind that needs
    // only finitely many instances (SPEC 5.7).
    let family = g.rng.chance(50).then(|| Family::finite(&mut g.rng));
    if let Some(family) = &family {
        out += &family.declarations();
    }
    for _ in 0..g.rng.range(1, 4) {
        out += &g.function();
        out.push('\n');
    }
    let mut main = g.main();
    if let Some(family) = &family {
        // Before the closing brace of `main`.
        main.truncate(main.len() - 2);
        main += &family.statements();
        main += "}\n";
    }
    out += &main;
    out
}

impl Typed {
    fn name(&mut self, prefix: &str) -> String {
        self.names += 1;
        format!("{prefix}{}", self.names)
    }

    fn any_type(&mut self) -> T {
        *self.rng.pick(ALL)
    }

    fn visible(&self, v: &Var) -> bool {
        !(self.in_lambda && v.mutable)
    }

    fn var_of(&mut self, ty: T) -> Option<String> {
        let found: Vec<&Var> = self
            .vars
            .iter()
            .filter(|v| v.ty == ty && self.visible(v))
            .collect();
        if found.is_empty() {
            return None;
        }
        let pick = self.rng.below(found.len());
        Some(found[pick].name.clone())
    }

    fn declare(&mut self, name: &str, ty: T, mutable: bool) {
        self.vars.push(Var {
            name: name.to_string(),
            ty,
            mutable,
            locked: false,
            fresh: false,
        });
    }

    // ---- Expressions ----

    fn int_literal(&mut self) -> String {
        match self.rng.below(40) {
            0 => "9223372036854775807".to_string(),
            1 => "4611686018427387904".to_string(),
            2 => "(-9223372036854775807 - 1)".to_string(),
            3..=6 => format!("{}", self.rng.below(1000)),
            7..=10 => format!("(-{})", self.rng.range(1, 9)),
            _ => format!("{}", self.rng.below(6)),
        }
    }

    fn str_literal(&mut self) -> String {
        let all = [
            "\"\"",
            "\"a\"",
            "\"tarn\"",
            "\"Lake District\"",
            "\"a,b,,c\"",
            "\"12\"",
            "\"-7\"",
            "\"line one\\nline two\"",
            "\"tab\\there\"",
            "\"quote \\\" and \\\\\"",
            "\"\\{braces\\}\"",
            "\"h\u{e9}llo w\u{f6}rld\"",
            "\"  padded  \"",
            "\"x\"",
            "`raw`",
            "``",
            "`\\d+ {not} \"interpolated\"`",
        ];
        (*self.rng.pick(&all)).to_string()
    }

    fn literal(&mut self, ty: T) -> String {
        match ty {
            Int => self.int_literal(),
            Bool => (*self.rng.pick(&["true", "false"])).to_string(),
            Str => self.str_literal(),
            Float => (*self.rng.pick(&[
                "0.0", "0.5", "1.0", "(-1.25)", "3.0", "1e10", "0.1", "2.5e-3", "100.0",
            ]))
            .to_string(),
            Ints => {
                let n = self.rng.range(1, 4);
                let items: Vec<String> = (0..n).map(|_| self.int_literal()).collect();
                format!("[{}]", items.join(", "))
            }
            Strs => {
                let n = self.rng.range(1, 3);
                let items: Vec<String> = (0..n).map(|_| self.str_literal()).collect();
                format!("[{}]", items.join(", "))
            }
            OptInt => format!("Some({})", self.int_literal()),
            OptStr => format!("Some({})", self.str_literal()),
            Pair => format!("({}, {})", self.int_literal(), self.str_literal()),
            Rec => format!(
                "Rec(n: {}, name: {}, items: {})",
                self.int_literal(),
                self.str_literal(),
                self.literal(Ints)
            ),
            Shape => match self.rng.below(3) {
                0 => "Dot".to_string(),
                1 => format!("Circle({})", self.int_literal()),
                _ => format!("Label({}, {})", self.str_literal(), self.int_literal()),
            },
            Map => {
                let n = self.rng.range(1, 3);
                let keys = ["\"a\"", "\"b\"", "\"tarn\"", "\"\""];
                let items: Vec<String> = (0..n)
                    .map(|i| format!("{}: {}", keys[i], self.int_literal()))
                    .collect();
                format!("[{}]", items.join(", "))
            }
            Fun => (*self.rng.pick(&[
                "twice",
                "adder(1)",
                "(fn(x: Int) => x - 1)",
                "(fn(x: Int) => x)",
            ]))
            .to_string(),
            Res => {
                if self.rng.chance(50) {
                    format!("ok({})", self.int_literal())
                } else {
                    format!("err({})", self.str_literal())
                }
            }
            Pairs => {
                let n = self.rng.range(1, 3);
                let items: Vec<String> = (0..n).map(|_| self.literal(Pair)).collect();
                format!("[{}]", items.join(", "))
            }
            OptPair => {
                if self.rng.chance(80) {
                    format!("Some({})", self.literal(Pair))
                } else {
                    "nobody()".to_string()
                }
            }
            Opt2 => match self.rng.below(4) {
                0 => "Some(none())".to_string(),
                _ => format!("Some(Some({}))", self.int_literal()),
            },
            Trio => {
                let middle = if self.rng.chance(70) {
                    self.literal(OptInt)
                } else {
                    "none()".to_string()
                };
                format!(
                    "({}, {middle}, {})",
                    self.str_literal(),
                    self.literal(Float)
                )
            }
            ResPair => {
                if self.rng.chance(60) {
                    format!("okp({})", self.literal(Pair))
                } else {
                    format!("errp({})", self.str_literal())
                }
            }
            Wide => format!(
                "({}, {}, {}, {})",
                self.int_literal(),
                self.str_literal(),
                self.literal(OptInt),
                self.str_literal()
            ),
            Hold => format!(
                "Hold(pair: {}, opt: {}, res: {}, trio: {})",
                self.literal(Pair),
                self.literal(OptStr),
                self.literal(Res),
                self.literal(Trio)
            ),
        }
    }

    fn leaf(&mut self, ty: T) -> String {
        if self.rng.chance(75)
            && let Some(name) = self.var_of(ty)
        {
            return name;
        }
        self.literal(ty)
    }

    /// A small index or count.
    fn small(&mut self, depth: u32) -> String {
        if depth > 0 && self.rng.chance(15) {
            self.expr(Int, depth - 1)
        } else {
            format!("{}", self.rng.below(3))
        }
    }

    /// A lambda with parameters of the given types whose body has type
    /// `ret`. It sees the immutable variables around it.
    fn lambda(&mut self, params: &[T], ret: T, depth: u32) -> String {
        let mark = self.vars.len();
        let was = std::mem::replace(&mut self.in_lambda, true);
        let mut names = Vec::new();
        for ty in params {
            let name = self.name("p");
            self.declare(&name, *ty, false);
            names.push(format!("{name}: {}", ty.name()));
        }
        let body = self.expr(ret, depth);
        let body = if ret == Str {
            format!("clip({body})")
        } else {
            body
        };
        self.vars.truncate(mark);
        self.in_lambda = was;
        format!("fn({}) => {body}", names.join(", "))
    }

    fn call(&mut self, ty: T, depth: u32) -> Option<String> {
        let found: Vec<usize> = (0..self.funcs.len())
            .filter(|i| self.funcs[*i].ret == ty)
            .collect();
        if found.is_empty() {
            return None;
        }
        let f = found[self.rng.below(found.len())];
        let params = self.funcs[f].params.clone();
        let args: Vec<String> = params.iter().map(|p| self.expr(*p, depth)).collect();
        Some(format!("{}({})", self.funcs[f].name, args.join(", ")))
    }

    /// `if`, or a `match` on a shape or an option, with a `ty` in each arm.
    /// On one line: it may stand inside a string.
    fn choice(&mut self, ty: T, depth: u32) -> String {
        match self.rng.below(4) {
            0 => {
                let subject = self.expr(Shape, depth);
                let mark = self.vars.len();
                let dot = self.expr(ty, depth);
                let r = self.name("r");
                self.declare(&r, Int, false);
                let circle = self.expr(ty, depth);
                self.vars.truncate(mark);
                let (s, n) = (self.name("s"), self.name("n"));
                self.declare(&s, Str, false);
                self.declare(&n, Int, false);
                let label = self.expr(ty, depth);
                self.vars.truncate(mark);
                if self.rng.chance(30) {
                    let guard = self.expr(Bool, depth);
                    let other = self.expr(ty, depth);
                    format!(
                        "match {subject} {{ Dot => {dot}, Circle({r}) if {r} > 2 and {guard} => {circle}, Label({s}, {n}) => {label}, _ => {other} }}"
                    )
                } else {
                    format!(
                        "match {subject} {{ Dot => {dot}, Circle({r}) => {circle}, Label({s}, {n}) => {label} }}"
                    )
                }
            }
            1 => {
                let (opt, inner) = if self.rng.chance(50) {
                    (OptInt, Int)
                } else {
                    (OptStr, Str)
                };
                let subject = self.expr(opt, depth);
                let mark = self.vars.len();
                let v = self.name("v");
                self.declare(&v, inner, false);
                let some = self.expr(ty, depth);
                self.vars.truncate(mark);
                let none = self.expr(ty, depth);
                format!("match {subject} {{ Some({v}) => {some}, None => {none} }}")
            }
            _ => {
                let cond = self.expr(Bool, depth);
                let (yes, no) = (self.expr(ty, depth), self.expr(ty, depth));
                format!("if {cond} {{ {yes} }} else {{ {no} }}")
            }
        }
    }

    pub fn expr(&mut self, ty: T, depth: u32) -> String {
        if depth == 0 || self.rng.chance(20) {
            return self.leaf(ty);
        }
        let d = depth - 1;
        if self.rng.chance(8) {
            return format!("({})", self.choice(ty, d));
        }
        if self.rng.chance(12)
            && let Some(call) = self.call(ty, d)
        {
            return call;
        }
        match ty {
            Int => match self.rng.below(38) {
                0..=4 => {
                    let op = *self.rng.pick(&["+", "+", "-", "-", "*", "&", "|", "^"]);
                    format!("({} {op} {})", self.expr(Int, d), self.expr(Int, d))
                }
                5 => {
                    let op = *self.rng.pick(&["/", "%"]);
                    let by = if self.rng.chance(85) {
                        format!("{}", self.rng.range(1, 7))
                    } else {
                        self.expr(Int, d)
                    };
                    format!("({} {op} {by})", self.expr(Int, d))
                }
                6 => {
                    let op = *self.rng.pick(&["<<", ">>"]);
                    let by = if self.rng.chance(95) {
                        self.rng.below(8)
                    } else {
                        64
                    };
                    format!("({} {op} {by})", self.expr(Int, d))
                }
                7 => format!("(-{})", self.expr(Int, d)),
                8 => format!("{}.len()", self.expr(Str, d)),
                9 => format!("{}.len()", self.expr(Ints, d)),
                10 => format!("{}.len()", self.expr(Strs, d)),
                11 => format!("{}.len()", self.expr(Map, d)),
                12 => format!("{}[{}]", self.expr(Ints, d), self.small(d)),
                13 => format!(
                    "{}.get({}).unwrap_or({})",
                    self.expr(Ints, d),
                    self.small(d),
                    self.expr(Int, d)
                ),
                14 => format!("{}.unwrap_or({})", self.expr(OptInt, d), self.expr(Int, d)),
                15 => format!(
                    "{}.get_or({}, {})",
                    self.expr(Map, d),
                    self.expr(Str, d),
                    self.expr(Int, d)
                ),
                16 => format!("{}.0", self.expr(Pair, d)),
                17 => format!("{}.n", self.expr(Rec, d)),
                18 => format!("{}.items.len()", self.expr(Rec, d)),
                19 => format!("{}({})", self.callable(d), self.expr(Int, d)),
                20 => format!(
                    "{}({}, {})",
                    self.rng.pick(&["min", "max"]),
                    self.expr(Int, d),
                    self.expr(Int, d)
                ),
                21 => format!("{}.abs()", self.expr(Int, d)),
                22 => {
                    let f = self.lambda(&[Int, Int], Int, d);
                    format!("{}.fold({}, {f})", self.expr(Ints, d), self.expr(Int, d))
                }
                23 => format!("{}.to_int()", self.expr(Float, d)),
                24 => {
                    let op = *self.rng.pick(&["wrap_add", "wrap_sub", "wrap_mul"]);
                    format!("{}.{op}({})", self.expr(Int, d), self.expr(Int, d))
                }
                25 => format!("{}.unwrap_or({})", self.expr(Res, d), self.expr(Int, d)),
                26 => format!("{}.unwrap()", self.expr(OptInt, d)),
                27 => format!("{}[{}]", self.expr(Str, d), self.small(d)),
                28 => format!("{}[{}]", self.expr(Map, d), self.expr(Str, d)),
                29 => format!("{}.unwrap()", self.expr(Res, d)),
                30 => format!("{}.len()", self.expr(Pairs, d)),
                31 => format!("{}[{}].0", self.expr(Pairs, d), self.small(d)),
                32 => format!(
                    "{}.unwrap_or({}).0",
                    self.expr(OptPair, d),
                    self.expr(Pair, d)
                ),
                33 => format!("{}.1.unwrap_or({})", self.expr(Trio, d), self.expr(Int, d)),
                34 => format!("{}.0", self.expr(Wide, d)),
                35 => format!(
                    "{}.unwrap_or({}).unwrap_or({})",
                    self.expr(Opt2, d),
                    self.expr(OptInt, d),
                    self.expr(Int, d)
                ),
                36 => format!("{}.pair.0", self.expr(Hold, d)),
                _ => format!(
                    "{}.unwrap_or({}).0",
                    self.expr(ResPair, d),
                    self.expr(Pair, d)
                ),
            },
            Bool => match self.rng.below(24) {
                0..=3 => {
                    let of = self.any_type();
                    let op = *self.rng.pick(&["==", "!="]);
                    format!("({} {op} {})", self.expr(of, d), self.expr(of, d))
                }
                4..=7 => {
                    // Ordering functions and maps is an error at run time.
                    let of = if self.rng.chance(2) {
                        *self.rng.pick(&[Fun, Map])
                    } else {
                        *self.rng.pick(ORDERED)
                    };
                    let op = *self.rng.pick(&["<", "<=", ">", ">="]);
                    format!("({} {op} {})", self.expr(of, d), self.expr(of, d))
                }
                8 => format!("(not {})", self.expr(Bool, d)),
                9 | 10 => {
                    let op = *self.rng.pick(&["and", "or"]);
                    format!("({} {op} {})", self.expr(Bool, d), self.expr(Bool, d))
                }
                11 => format!("{}.contains({})", self.expr(Str, d), self.expr(Str, d)),
                12 => format!("{}.contains({})", self.expr(Ints, d), self.expr(Int, d)),
                13 => format!("{}.is_empty()", self.expr(Strs, d)),
                14 => format!("{}.is_some()", self.expr(OptStr, d)),
                15 => format!("{}.has({})", self.expr(Map, d), self.expr(Str, d)),
                16 => format!("{}.starts_with({})", self.expr(Str, d), self.expr(Str, d)),
                17 => {
                    let f = self.lambda(&[Int], Bool, d);
                    format!(
                        "{}.{}({f})",
                        self.expr(Ints, d),
                        self.rng.pick(&["any", "all"])
                    )
                }
                18 => {
                    let of = self.any_type();
                    format!("same({}, {})", self.expr(of, d), self.expr(of, d))
                }
                19 => format!("{}.is_ok()", self.expr(Res, d)),
                20 => format!("{}.is_some()", self.expr(OptPair, d)),
                21 => format!("{}.contains({})", self.expr(Pairs, d), self.expr(Pair, d)),
                22 => format!("{}.is_err()", self.expr(ResPair, d)),
                _ => format!("{}.is_none()", self.expr(Opt2, d)),
            },
            Str => match self.rng.below(26) {
                0 | 1 => format!("({} + {})", self.expr(Str, d), self.expr(Str, d)),
                2..=5 => {
                    let n = self.rng.range(1, 3);
                    let mut text = String::from("\"");
                    for i in 0..n {
                        if i > 0 {
                            text += *self.rng.pick(&[" ", ", ", "-", "", " = "]);
                        }
                        let of = self.any_type();
                        text += &format!("{{{}}}", self.expr(of, d));
                    }
                    text + "\""
                }
                6 => {
                    let of = self.any_type();
                    format!("str({})", self.expr(of, d))
                }
                7 => format!(
                    "{}.{}()",
                    self.expr(Str, d),
                    self.rng.pick(&["to_upper", "to_lower", "trim"])
                ),
                8 => format!(
                    "{}.slice({}, {})",
                    self.expr(Str, d),
                    self.small(d),
                    self.small(d)
                ),
                9 => format!("{}.repeat({})", self.expr(Str, d), self.rng.below(4)),
                10 => format!("{}.join({})", self.str_literal(), self.expr(Strs, d)),
                11 => format!("{}[{}]", self.expr(Strs, d), self.small(d)),
                12 => format!("{}.unwrap_or({})", self.expr(OptStr, d), self.expr(Str, d)),
                13 => format!("{}.1", self.expr(Pair, d)),
                14 => format!("{}.name", self.expr(Rec, d)),
                15 => format!("{}.to_hex()", self.expr(Int, d)),
                16 => format!("{}.fixed({})", self.expr(Float, d), self.rng.below(4)),
                17 => format!(
                    "{}.replace({}, {})",
                    self.expr(Str, d),
                    self.str_literal(),
                    self.str_literal()
                ),
                18 => format!("{}.pad_left({})", self.expr(Str, d), self.rng.below(8)),
                19 => format!("Str.from_bytes({})", self.expr(Ints, d)),
                20 => format!("{}.expect({})", self.expr(OptStr, d), self.str_literal()),
                21 => {
                    let f = self.lambda(&[Str, Str], Str, d);
                    format!("{}.fold({}, {f})", self.expr(Strs, d), self.expr(Str, d))
                }
                22 => format!("{}.0", self.expr(Trio, d)),
                23 => format!("{}.3", self.expr(Wide, d)),
                24 => format!("{}[{}].1", self.expr(Pairs, d), self.small(d)),
                _ => format!(
                    "{}.opt.unwrap_or({})",
                    self.expr(Hold, d),
                    self.expr(Str, d)
                ),
            },
            Float => match self.rng.below(9) {
                0..=2 => {
                    let op = *self.rng.pick(&["+", "-", "*", "/", "%"]);
                    format!("({} {op} {})", self.expr(Float, d), self.expr(Float, d))
                }
                3 => format!("{}.to_float()", self.expr(Int, d)),
                4 | 5 => {
                    let f = *self.rng.pick(&[
                        "sqrt", "floor", "ceil", "round", "trunc", "abs", "sin", "cos", "exp", "ln",
                    ]);
                    format!("{}.{f}()", self.expr(Float, d))
                }
                6 => format!("(-{})", self.expr(Float, d)),
                7 => format!("{}.2", self.expr(Trio, d)),
                _ => format!("{}.pow({})", self.expr(Float, d), self.expr(Float, d)),
            },
            Ints => match self.rng.below(10) {
                0 | 1 => {
                    let n = self.rng.range(1, 3);
                    let items: Vec<String> = (0..n).map(|_| self.expr(Int, d)).collect();
                    format!("[{}]", items.join(", "))
                }
                2 => format!("{}.copy()", self.expr(Ints, d)),
                3 => format!(
                    "{}.slice({}, {})",
                    self.expr(Ints, d),
                    self.small(d),
                    self.small(d)
                ),
                4 => {
                    let f = self.lambda(&[Int], Int, d);
                    format!("{}.map({f})", self.expr(Ints, d))
                }
                5 => {
                    let f = self.lambda(&[Int], Bool, d);
                    format!("{}.filter({f})", self.expr(Ints, d))
                }
                6 => format!("{}.bytes()", self.kept(d)),
                7 => format!("{}.values()", self.expr(Map, d)),
                8 => format!("{}.items", self.expr(Rec, d)),
                _ => {
                    let f = self.lambda(&[Str], Int, d);
                    format!("{}.map({f})", self.expr(Strs, d))
                }
            },
            Strs => match self.rng.below(7) {
                0 | 1 => {
                    let n = self.rng.range(1, 3);
                    let items: Vec<String> = (0..n).map(|_| self.kept(d)).collect();
                    format!("[{}]", items.join(", "))
                }
                2 => format!(
                    "{}.split({})",
                    self.kept(d),
                    self.rng.pick(&["\",\"", "\" \"", "\"a\""])
                ),
                3 => {
                    let f = self.lambda(&[Str], Str, d);
                    format!("{}.map({f})", self.expr(Strs, d))
                }
                4 => format!("{}.keys()", self.expr(Map, d)),
                5 => {
                    let f = self.lambda(&[Int], Str, d);
                    format!("{}.map({f})", self.expr(Ints, d))
                }
                _ => format!("{}.lines()", self.kept(d)),
            },
            OptInt => match self.rng.below(12) {
                0 => format!("Some({})", self.expr(Int, d)),
                1 => format!("{}.get({})", self.expr(Ints, d), self.small(d)),
                2 => format!(
                    "{}.{}()",
                    self.expr(Ints, d),
                    self.rng.pick(&["first", "last"])
                ),
                3 => format!("{}.to_int()", self.expr(Str, d)),
                4 => format!("{}.get({})", self.expr(Map, d), self.expr(Str, d)),
                5 => format!("{}.find({})", self.expr(Str, d), self.expr(Str, d)),
                6 => format!("{}.index_of({})", self.expr(Ints, d), self.expr(Int, d)),
                7 => format!("{}.ok()", self.expr(Res, d)),
                8 => format!("{}.1", self.expr(Trio, d)),
                9 => format!("{}.2", self.expr(Wide, d)),
                10 => format!("{}.unwrap_or({})", self.expr(Opt2, d), self.expr(OptInt, d)),
                _ => format!("{}.index_of({})", self.expr(Pairs, d), self.expr(Pair, d)),
            },
            OptStr => match self.rng.below(6) {
                0 => format!("Some({})", self.kept(d)),
                1 => format!("{}.get({})", self.expr(Strs, d), self.small(d)),
                2 => format!(
                    "{}.{}()",
                    self.expr(Strs, d),
                    self.rng.pick(&["first", "last"])
                ),
                3 => {
                    let f = self.lambda(&[Int], Str, d);
                    format!("{}.map({f})", self.expr(OptInt, d))
                }
                4 => format!("{}.opt", self.expr(Hold, d)),
                _ => {
                    let f = self.lambda(&[Str], Bool, d);
                    format!("{}.find({f})", self.expr(Strs, d))
                }
            },
            Pair => match self.rng.below(10) {
                0 => format!("{}.pair", self.expr(Hold, d)),
                1 => format!("{}[{}]", self.expr(Pairs, d), self.small(d)),
                2 => format!(
                    "{}.unwrap_or({})",
                    self.expr(OptPair, d),
                    self.expr(Pair, d)
                ),
                3 => format!(
                    "{}.unwrap_or({})",
                    self.expr(ResPair, d),
                    self.expr(Pair, d)
                ),
                _ => format!("({}, {})", self.expr(Int, d), self.kept(d)),
            },
            Rec => format!(
                "Rec(n: {}, name: {}, items: {})",
                self.expr(Int, d),
                self.kept(d),
                self.expr(Ints, d)
            ),
            Shape => match self.rng.below(3) {
                0 => "Dot".to_string(),
                1 => format!("Circle({})", self.expr(Int, d)),
                _ => format!("Label({}, {})", self.kept(d), self.expr(Int, d)),
            },
            Map => {
                let n = self.rng.range(1, 3);
                let items: Vec<String> = (0..n)
                    .map(|_| format!("{}: {}", self.kept(d), self.expr(Int, d)))
                    .collect();
                format!("[{}]", items.join(", "))
            }
            Fun => match self.rng.below(4) {
                // In parentheses: the body of a lambda takes all it can.
                0 => format!("({})", self.lambda(&[Int], Int, d)),
                1 => format!("adder({})", self.expr(Int, d)),
                2 => "twice".to_string(),
                _ => self.leaf(Fun),
            },
            Res => match self.rng.below(5) {
                0 => format!("ok({})", self.expr(Int, d)),
                1 => format!("err({})", self.kept(d)),
                2 => format!("{}.ok_or({})", self.expr(OptInt, d), self.kept(d)),
                3 => format!("{}.res", self.expr(Hold, d)),
                _ => {
                    let f = self.lambda(&[Int], Int, d);
                    format!("{}.map({f})", self.expr(Res, d))
                }
            },
            Pairs => match self.rng.below(9) {
                0 | 1 => {
                    let n = self.rng.range(1, 3);
                    let items: Vec<String> = (0..n).map(|_| self.expr(Pair, d)).collect();
                    format!("[{}]", items.join(", "))
                }
                2 => format!("{}.copy()", self.expr(Pairs, d)),
                3 => format!(
                    "{}.slice({}, {})",
                    self.expr(Pairs, d),
                    self.small(d),
                    self.small(d)
                ),
                4 => {
                    let f = self.lambda(&[Int], Pair, d);
                    format!("{}.map({f})", self.expr(Ints, d))
                }
                5 => {
                    let f = self.lambda(&[Pair], Bool, d);
                    format!("{}.filter({f})", self.expr(Pairs, d))
                }
                6 => format!("List.filled({}, {})", self.rng.below(4), self.expr(Pair, d)),
                7 => {
                    let f = self.lambda(&[Pair], Pair, d);
                    format!("{}.map({f})", self.expr(Pairs, d))
                }
                _ => self.leaf(Pairs),
            },
            OptPair => match self.rng.below(7) {
                0 => format!("Some({})", self.expr(Pair, d)),
                1 => format!("{}.get({})", self.expr(Pairs, d), self.small(d)),
                2 => format!(
                    "{}.{}()",
                    self.expr(Pairs, d),
                    self.rng.pick(&["first", "last"])
                ),
                3 => {
                    let f = self.lambda(&[Pair], Bool, d);
                    format!("{}.find({f})", self.expr(Pairs, d))
                }
                4 => format!("{}.ok()", self.expr(ResPair, d)),
                5 => {
                    let f = self.lambda(&[Int], Pair, d);
                    format!("{}.map({f})", self.expr(OptInt, d))
                }
                _ => "nobody()".to_string(),
            },
            Opt2 => match self.rng.below(4) {
                0 | 1 => format!("Some({})", self.expr(OptInt, d)),
                2 => format!(
                    "[{}, {}].get({})",
                    self.expr(OptInt, d),
                    self.expr(OptInt, d),
                    self.small(d)
                ),
                _ => {
                    let f = self.lambda(&[Int], OptInt, d);
                    format!("{}.map({f})", self.expr(OptInt, d))
                }
            },
            Trio => match self.rng.below(4) {
                0 => format!("{}.trio", self.expr(Hold, d)),
                _ => format!(
                    "({}, {}, {})",
                    self.kept(d),
                    self.expr(OptInt, d),
                    self.expr(Float, d)
                ),
            },
            ResPair => match self.rng.below(5) {
                0 => format!("okp({})", self.expr(Pair, d)),
                1 => format!("errp({})", self.kept(d)),
                2 => format!("{}.ok_or({})", self.expr(OptPair, d), self.kept(d)),
                3 => {
                    let f = self.lambda(&[Int], Pair, d);
                    format!("{}.map({f})", self.expr(Res, d))
                }
                _ => {
                    let f = self.lambda(&[Str], Str, d);
                    format!("{}.map_err({f})", self.expr(ResPair, d))
                }
            },
            Wide => format!(
                "({}, {}, {}, {})",
                self.expr(Int, d),
                self.kept(d),
                self.expr(OptInt, d),
                self.kept(d)
            ),
            Hold => format!(
                "Hold(pair: {}, opt: {}, res: {}, trio: {})",
                self.expr(Pair, d),
                self.expr(OptStr, d),
                self.expr(Res, d),
                self.expr(Trio, d)
            ),
        }
    }

    /// Something of type `fn(Int) -> Int` that can stand before `(`.
    fn callable(&mut self, depth: u32) -> String {
        match self.var_of(Fun) {
            Some(name) if self.rng.chance(60) => name,
            _ if self.rng.chance(50) => "twice".to_string(),
            _ => format!("adder({})", self.expr(Int, depth)),
        }
    }

    /// A string that will be stored somewhere: clipped, unless it is short
    /// for certain.
    fn kept(&mut self, depth: u32) -> String {
        let e = self.expr(Str, depth);
        let simple =
            e.starts_with('"') && !e.contains('{') || e.chars().all(|c| c.is_ascii_alphanumeric());
        if simple { e } else { format!("clip({e})") }
    }

    /// An expression for a binding: strings are clipped.
    fn bound(&mut self, ty: T, depth: u32) -> String {
        let e = self.expr(ty, depth);
        if ty == Str { format!("clip({e})") } else { e }
    }

    // ---- Statements ----

    fn show(&mut self, pad: &str) -> String {
        let ty = self.any_type();
        let e = self.expr(ty, 2);
        if self.in_main && self.rng.chance(70) {
            format!("{pad}w.out.print(\"{{{e}}}\")\n")
        } else {
            format!("{pad}debug({e})\n")
        }
    }

    fn block(&mut self, indent: usize, depth: u32, count: usize) -> String {
        let mark = self.vars.len();
        let mut out = String::new();
        for _ in 0..count {
            out += &self.stmt(indent, depth);
        }
        self.vars.truncate(mark);
        out
    }

    /// `let v = xs[1]`, `let v = hold.pair.1`: a value read out of a list
    /// or a struct and kept under a name. What follows in the block may
    /// replace it there, remove it, or leave it alone; the native backend
    /// takes a reference for the name only where it has to
    /// (`src/native/quiet.rs`), and these are the programs that tell
    /// whether it knows where that is.
    fn read(&mut self, pad: &str) -> Option<String> {
        // Whichever of these has a variable in sight, starting anywhere.
        let kinds = [Strs, Pairs, Hold, Strs, Rec, Pairs, Pair, Hold, Trio];
        let start = self.rng.below(kinds.len());
        let (from, base) = (0..kinds.len()).find_map(|i| {
            let from = kinds[(start + i) % kinds.len()];
            Some((from, self.var_of(from)?))
        })?;
        Some(self.read_from(pad, from, &base))
    }

    /// The same, of the variable `base` of type `from`.
    fn read_from(&mut self, pad: &str, from: T, base: &str) -> String {
        let at = if self.rng.chance(85) {
            format!("{}", self.rng.below(3))
        } else {
            self.small(1)
        };
        let (ty, value) = match (from, self.rng.below(6)) {
            (Strs, _) => (Str, format!("{base}[{at}]")),
            (Pairs, 0..=2) => (Pair, format!("{base}[{at}]")),
            (Pairs, _) => (Str, format!("{base}[{at}].1")),
            (Hold, 0) => (Pair, format!("{base}.pair")),
            (Hold, 1) => (OptStr, format!("{base}.opt")),
            (Hold, 2) => (Res, format!("{base}.res")),
            (Hold, 3) => (Trio, format!("{base}.trio")),
            (Hold, 4) => (Str, format!("{base}.pair.1")),
            (Hold, _) => (Str, format!("{base}.trio.0")),
            (Rec, 0..=2) => (Str, format!("{base}.name")),
            (Rec, _) => (Ints, format!("{base}.items")),
            (Pair, _) => (Str, format!("{base}.1")),
            _ => (Str, format!("{base}.0")),
        };
        let name = self.name("v");
        let list = matches!(from, Strs | Pairs);
        let simple = at.bytes().all(|b| b.is_ascii_digit());
        // Most reads are in a block of their own, where the rest of the
        // block is all that can disturb them, and a read of an element first
        // makes sure that it is there: a program that stops at the read
        // tells nothing about what follows it.
        if (!list || simple) && self.rng.chance(70) {
            let inner = format!("{pad}  ");
            let guard = if list {
                format!("{base}.len() > {at}")
            } else {
                "true".to_string()
            };
            let mut out = format!("{pad}if {guard} {{\n");
            if self.rng.chance(70) {
                out += &self.renew(&inner, from, base, &at, &value);
            }
            // One time in four the value is an operand, and a later operand
            // replaces it where it was read from.
            let tangled = match from {
                Strs => Some((format!("{base}[{at}]"), format!("put_str({base}, {at})"))),
                Pairs => Some((format!("{base}[{at}].1"), format!("put_pair({base}, {at})"))),
                Hold if value.contains(".pair") => {
                    Some((format!("{base}.pair.1"), format!("put_hold({base})")))
                }
                _ => None,
            };
            if let Some((first, second)) = tangled
                && self.rng.chance(25)
            {
                out += &match self.rng.below(4) {
                    0 => format!("{inner}debug({first} + {second})\n"),
                    1 => format!("{inner}debug(join2({first}, {second}))\n"),
                    2 => format!("{inner}debug(\"{{{first}}}{{{second}}}\")\n"),
                    _ => format!("{inner}debug({first} == {second})\n"),
                };
                return out + &format!("{pad}}}\n");
            }
            out += &format!("{inner}let {name}: {} = {value}\n", ty.name());
            // Mostly the place it was read from gets another value at
            // once, and then the name is used in a way that needs a
            // reference: a backend that took none for the name fails here.
            if self.rng.chance(70) {
                out += &self.disturb(&inner, from, base, &at, &value);
            }
            out += &format!("{inner}debug([{name}])\n{pad}}}\n");
            return out;
        }
        let mut out = String::new();
        if !list && self.rng.chance(60) {
            out += &self.renew(pad, from, base, &at, &value);
        }
        out += &format!("{pad}let {name}: {} = {value}\n", ty.name());
        if self.rng.chance(50) {
            out += &self.disturb(pad, from, base, &at, &value);
        }
        if self.rng.chance(60) {
            out += &format!("{pad}debug([{name}])\n");
        }
        self.declare(&name, ty, false);
        out
    }

    /// A statement that puts a value that is counted, and that nothing
    /// else holds, where `value` reads from.
    fn renew(&mut self, pad: &str, from: T, base: &str, at: &str, value: &str) -> String {
        match from {
            Strs => format!("{pad}{base}[{at}] = {}\n", self.counted(Str)),
            Pairs => format!("{pad}{base}[{at}] = {}\n", self.counted(Pair)),
            Hold => {
                let field = value[base.len() + 1..].split('.').next().unwrap_or("pair");
                let item = self.counted(match field {
                    "pair" => Pair,
                    "opt" => OptStr,
                    "res" => Res,
                    _ => Trio,
                });
                format!("{pad}{base}.{field} = {item}\n")
            }
            _ => String::new(),
        }
    }

    /// A struct that holds lists of structs and of lists, a read through
    /// several of these, and something that takes away one link of the
    /// chain: the leaf, an object in the middle, or the list at the top;
    /// by a store, through another name for the same object, through a
    /// lambda or a function; right after the read, inside a later
    /// statement, or in the value of the block.
    fn deep(&mut self, pad: &str) -> String {
        let d = self.name("d");
        let hold = |g: &mut Self| {
            format!(
                "Hold(pair: {}, opt: {}, res: {}, trio: {})",
                g.counted(Pair),
                g.counted(OptStr),
                g.counted(Res),
                g.counted(Trio)
            )
        };
        let mut out = format!(
            "{pad}let {d}: Deep = Deep(holds: [{}, {}], rows: [[{}, {}], [{}]])\n",
            hold(self),
            hold(self),
            self.counted(Str),
            self.counted(Str),
            self.counted(Str)
        );
        let i = self.rng.below(2);
        // What is read, its type, and the stores that replace each link
        // below the top one.
        let (read, ty, links): (String, &str, Vec<String>) = match self.rng.below(6) {
            0 => (
                format!("{d}.holds[{i}].pair.1"),
                "Str",
                vec![
                    format!("{d}.holds[{i}].pair = {}", self.counted(Pair)),
                    format!("{d}.holds[{i}] = {}", hold(self)),
                ],
            ),
            1 => (
                format!("{d}.holds[{i}].trio.0"),
                "Str",
                vec![
                    format!("{d}.holds[{i}].trio = {}", self.counted(Trio)),
                    format!("{d}.holds[{i}] = {}", hold(self)),
                ],
            ),
            2 => (
                format!("{d}.holds[{i}].opt"),
                "Str?",
                vec![
                    format!("{d}.holds[{i}].opt = None"),
                    format!("{d}.holds[{i}] = {}", hold(self)),
                ],
            ),
            3 => (
                format!("{d}.rows[{i}][0]"),
                "Str",
                vec![
                    format!("{d}.rows[{i}][0] = {}", self.counted(Str)),
                    format!("{d}.rows[{i}] = [{}]", self.counted(Str)),
                    format!("{d}.rows[{i}].clear()"),
                ],
            ),
            4 => (
                format!("{d}.rows[{i}]"),
                "List[Str]",
                vec![format!("{d}.rows[{i}] = [{}]", self.counted(Str))],
            ),
            _ => (
                format!("{d}.holds[{i}]"),
                "Hold",
                vec![format!("{d}.holds[{i}] = {}", hold(self))],
            ),
        };
        let inner = format!("{pad}  ");
        let v = self.name("v");
        // The value as an operand, with a later operand that empties the
        // lists.
        if ty == "Str" && self.rng.chance(20) {
            let line = match self.rng.below(5) {
                0 => format!("debug({read} + wiped({d}))"),
                4 => format!("debug(taken({read}, {d}))"),
                1 => format!("debug(join2({read}, wiped({d})))"),
                2 => format!("debug(\"{{{read}}}{{wiped({d})}}\")"),
                _ => format!("{d}.rows[{i}][wipe({d})] = {read}"),
            };
            return out + &format!("{pad}{line}\n");
        }
        // The disturbance: one link by a store, or the top by another
        // route.
        let mut before = String::new();
        let disturb = match self.rng.below(8) {
            0..=2 => links[self.rng.below(links.len())].clone(),
            3 => format!("{d}.holds = []\n{inner}{d}.rows = []"),
            4 => {
                let other = self.name("v");
                before = format!("{inner}let {other} = {d}\n");
                format!("{other}.holds.clear()\n{inner}{other}.rows.clear()")
            }
            5 => {
                let f = self.name("f");
                before = format!("{inner}let {f} = fn() => wipe({d})\n");
                format!("debug({f}())")
            }
            6 => format!("debug(wipe({d}))"),
            _ => String::new(),
        };
        // Where it stands.
        let placed = match self.rng.below(5) {
            _ if disturb.is_empty() => String::new(),
            0 => format!("{inner}if {d}.holds.len() >= 0 {{\n{inner}  {disturb}\n{inner}}}\n")
                .replace(
                    &format!("\n{inner}{d}.rows"),
                    &format!("\n{inner}  {d}.rows"),
                ),
            1 => format!("{inner}for _ in 0..1 {{\n{inner}  {disturb}\n{inner}}}\n"),
            _ => format!("{inner}{disturb}\n"),
        };
        // Sometimes the read goes through a local that is itself read
        // from the struct.
        let (first, second) = match read.find("].") {
            Some(at) if self.rng.chance(40) => {
                let mid = self.name("v");
                (
                    format!("{inner}let {mid} = {}\n", &read[..=at]),
                    format!("{mid}{}", &read[at + 1..]),
                )
            }
            _ => (String::new(), read.clone()),
        };
        if self.rng.chance(25) {
            // The read, and then the value of the block, which disturbs
            // before it uses what was read.
            let n = self.name("v");
            out += &format!("{pad}let {n}: Int = if true {{\n{before}{first}");
            out += &format!("{inner}let {v}: {ty} = {second}\n");
            out += &format!("{inner}wipe({d}) + [{v}].len()\n{pad}}} else {{\n{inner}0\n{pad}}}\n");
            return out + &format!("{pad}debug({n})\n");
        }
        out += &format!("{pad}if true {{\n{before}{first}");
        out += &format!("{inner}let {v}: {ty} = {second}\n{placed}");
        out + &format!("{inner}debug([{v}])\n{pad}}}\n")
    }

    /// A value with a string in it that is counted and that nothing else
    /// holds.
    fn counted(&mut self, ty: T) -> String {
        // Of a literal: nothing here can stop the program.
        let text = format!("clip({})", self.str_literal());
        match ty {
            Str => text,
            Pair => format!("({}, {text})", self.rng.below(9)),
            OptStr => format!("Some({text})"),
            Res => format!("err({text})"),
            _ => format!("({text}, None, 0.5)"),
        }
    }

    /// A statement after which `base`, a variable of type `from`, no
    /// longer holds what `value` read from it, or may not.
    fn disturb(&mut self, pad: &str, from: T, base: &str, at: &str, value: &str) -> String {
        let var = self.vars.iter().rev().find(|v| v.name == base);
        let assignable = var.is_some_and(|v| v.mutable && !v.locked) && !self.in_lambda;
        let simple = at.bytes().all(|b| b.is_ascii_digit());
        let roll = self.rng.below(10);
        if assignable && roll < 3 {
            return format!("{pad}{base} = {}\n", self.expr(from, 2));
        }
        match from {
            Strs | Pairs => {
                let item = if from == Strs {
                    self.bound(Str, 2)
                } else {
                    self.expr(Pair, 2)
                };
                match roll {
                    0..=3 if simple => format!("{pad}{base}[{at}] = {item}\n"),
                    4 if simple && from == Strs => format!("{pad}set_str({base}, {at}, {item})\n"),
                    5 | 6 if simple => format!("{pad}debug({base}.remove({at}))\n"),
                    7 if !assignable && !self.in_lambda => {
                        // A lambda sees only what never changes.
                        let f = self.name("f");
                        format!("{pad}let {f} = fn() => {base}.clear()\n{pad}{f}()\n")
                    }
                    8 => format!("{pad}{base}.clear()\n"),
                    _ => format!("{pad}debug({base}.pop())\n"),
                }
            }
            Hold => {
                let field = value[base.len() + 1..].split('.').next().unwrap_or("pair");
                match field {
                    "pair" if roll < 5 => {
                        format!("{pad}set_pair({base}, {})\n", self.expr(Pair, 2))
                    }
                    "pair" => format!("{pad}{base}.pair = {}\n", self.expr(Pair, 2)),
                    "opt" => format!("{pad}{base}.opt = {}\n", self.expr(OptStr, 2)),
                    "res" => format!("{pad}{base}.res = {}\n", self.expr(Res, 2)),
                    _ => format!("{pad}{base}.trio = {}\n", self.expr(Trio, 2)),
                }
            }
            Rec if value.ends_with(".items") => {
                format!("{pad}{base}.items = {}\n", self.expr(Ints, 2))
            }
            _ => String::new(),
        }
    }

    fn leave(&mut self, pad: &str) -> String {
        match self.ret {
            _ if self.loops > 0 && self.rng.chance(60) => {
                format!("{pad}{}\n", self.rng.pick(&["break", "continue"]))
            }
            Some(ty) => format!("{pad}return {}\n", self.bound(ty, 1)),
            None => format!("{pad}return\n"),
        }
    }

    fn stmt(&mut self, indent: usize, depth: u32) -> String {
        let pad = "  ".repeat(indent);
        let inner = "  ".repeat(indent + 1);
        let roll = self.rng.below(if depth == 0 { 14 } else { 29 });
        match roll {
            0..=3 if self.rng.chance(40) => match self.read(&pad) {
                Some(text) => text,
                None => self.show(&pad),
            },
            0..=3 => {
                let ty = self.any_type();
                let mut value = self.bound(ty, 3);
                let name = self.name("v");
                let mut mutable = self.rng.chance(40);
                // A copy has no other name: such a list may grow later.
                let fresh = matches!(ty, Ints | Strs | Pairs) && self.rng.chance(60);
                if fresh {
                    value = format!("{value}.copy()");
                    mutable = false;
                }
                self.declare(&name, ty, mutable);
                self.vars.last_mut().expect("just declared").fresh = fresh;
                format!(
                    "{pad}{} {name}: {} = {value}\n",
                    if mutable { "var" } else { "let" },
                    ty.name()
                )
            }
            4 | 5 => self.show(&pad),
            6 | 7 => {
                let found: Vec<(String, T)> = self
                    .vars
                    .iter()
                    .filter(|v| v.mutable && !v.locked && self.visible(v))
                    .map(|v| (v.name.clone(), v.ty))
                    .collect();
                if found.is_empty() {
                    return self.show(&pad);
                }
                let (name, ty) = found[self.rng.below(found.len())].clone();
                if ty == Int && self.rng.chance(40) {
                    let op = *self.rng.pick(&["+=", "-=", "*="]);
                    return format!("{pad}{name} {op} {}\n", self.expr(Int, 2));
                }
                format!("{pad}{name} = {}\n", self.bound(ty, 3))
            }
            8 if self.rng.chance(50) => match self.var_of(Hold) {
                Some(hold) => match self.rng.below(4) {
                    0 => format!("{pad}{hold}.pair = {}\n", self.expr(Pair, 2)),
                    1 => format!("{pad}{hold}.opt = {}\n", self.expr(OptStr, 2)),
                    2 => format!("{pad}{hold}.res = {}\n", self.expr(Res, 2)),
                    _ => format!("{pad}{hold}.trio = {}\n", self.expr(Trio, 2)),
                },
                None => self.show(&pad),
            },
            8 => match self.var_of(Rec) {
                Some(rec) if self.rng.chance(50) => {
                    format!("{pad}{rec}.n = {}\n", self.expr(Int, 2))
                }
                Some(rec) => format!("{pad}{rec}.items = {}\n", self.expr(Ints, 2)),
                None => self.show(&pad),
            },
            9 if self.rng.chance(40) => match self.var_of(Pairs) {
                Some(list) => format!("{pad}{list}[{}] = {}\n", self.small(1), self.expr(Pair, 2)),
                None => self.show(&pad),
            },
            9 if self.rng.chance(30) => match self.var_of(Strs) {
                Some(list) => format!("{pad}{list}[{}] = {}\n", self.small(1), self.bound(Str, 2)),
                None => self.show(&pad),
            },
            9 => match self.var_of(Ints) {
                Some(list) => format!("{pad}{list}[{}] = {}\n", self.small(1), self.expr(Int, 2)),
                None => self.show(&pad),
            },
            10 => match self.var_of(Map) {
                Some(map) if self.rng.chance(70) => {
                    format!("{pad}{map}[{}] = {}\n", self.kept(1), self.expr(Int, 2))
                }
                Some(map) => format!("{pad}debug({map}.remove({}))\n", self.expr(Str, 1)),
                None => self.show(&pad),
            },
            11 => {
                // Lists grow only where no loop over a list can see it.
                let fresh: Vec<(String, T)> = self
                    .vars
                    .iter()
                    .filter(|v| v.fresh && self.visible(v))
                    .map(|v| (v.name.clone(), v.ty))
                    .collect();
                if fresh.is_empty() || self.list_loops > 0 || self.in_lambda {
                    return self.show(&pad);
                }
                let (name, ty) = fresh[self.rng.below(fresh.len())].clone();
                let item = match ty {
                    Ints => self.expr(Int, 2),
                    Pairs => self.expr(Pair, 2),
                    _ => self.bound(Str, 2),
                };
                if self.rng.chance(70) {
                    format!("{pad}{name}.push({item})\n")
                } else {
                    format!("{pad}{name}.insert({}, {item})\n", self.small(1))
                }
            }
            12 => {
                let ty = *self.rng.pick(&[Ints, Ints, Strs, Strs, Pairs]);
                match self.var_of(ty) {
                    Some(list) => match self.rng.below(5) {
                        0 => format!("{pad}debug({list}.pop())\n"),
                        1 => format!("{pad}{list}.reverse()\n"),
                        2 => format!("{pad}{list}.sort()\n"),
                        3 => format!("{pad}debug({list}.remove({}))\n", self.small(1)),
                        _ => format!("{pad}{list}.clear()\n"),
                    },
                    None => self.show(&pad),
                }
            }
            13 => {
                // Both results fail with a `Str`, so `?` passes either on.
                if !matches!(self.ret, Some(Res | ResPair)) || self.in_lambda {
                    self.show(&pad)
                } else if self.rng.chance(50) {
                    let name = self.name("q");
                    let value = self.expr(Res, 2);
                    self.declare(&name, Int, false);
                    format!("{pad}let {name}: Int = {value}?\n")
                } else {
                    let (a, b) = (self.name("q"), self.name("q"));
                    let value = self.expr(ResPair, 2);
                    self.declare(&a, Int, false);
                    self.declare(&b, Str, false);
                    format!("{pad}let ({a}, {b}) = {value}?\n")
                }
            }
            14 | 15 => {
                let cond = self.expr(Bool, 2);
                let yes = self.block(indent + 1, depth - 1, 2);
                if self.rng.chance(50) {
                    let no = self.block(indent + 1, depth - 1, 2);
                    format!("{pad}if {cond} {{\n{yes}{pad}}} else {{\n{no}{pad}}}\n")
                } else {
                    format!("{pad}if {cond} {{\n{yes}{pad}}}\n")
                }
            }
            16 => {
                // A way out, inside an `if`.
                let cond = self.expr(Bool, 2);
                let out = self.leave(&inner);
                format!("{pad}if {cond} {{\n{out}{pad}}}\n")
            }
            17 | 18 => {
                let i = self.name("i");
                let range = match self.rng.below(4) {
                    0 => format!("0..{}", self.rng.below(4)),
                    1 => format!("1..={}", self.rng.below(4)),
                    2 => "9223372036854775806..=9223372036854775807".to_string(),
                    _ => format!("{}..{}", self.rng.below(3), self.rng.below(5)),
                };
                let mark = self.vars.len();
                self.declare(&i, Int, false);
                self.loops += 1;
                let body = self.block(indent + 1, depth - 1, 2);
                self.loops -= 1;
                self.vars.truncate(mark);
                format!("{pad}for {i} in {range} {{\n{body}{pad}}}\n")
            }
            19 | 20 => {
                let (list_ty, item_ty) = match self.rng.below(5) {
                    0 => (Ints, Int),
                    1 => (Strs, Str),
                    2 | 3 => (Pairs, Pair),
                    _ => (Ints, Int),
                };
                let list = self.expr(list_ty, 2);
                let mark = self.vars.len();
                // A pair is taken apart in the loop, or kept whole.
                let x = if item_ty == Pair && self.rng.chance(60) {
                    let (a, b) = (self.name("x"), self.name("x"));
                    self.declare(&a, Int, false);
                    self.declare(&b, Str, false);
                    format!("({a}, {b})")
                } else {
                    let x = self.name("x");
                    self.declare(&x, item_ty, false);
                    x
                };
                self.loops += 1;
                self.list_loops += 1;
                let body = self.block(indent + 1, depth - 1, 2);
                self.list_loops -= 1;
                self.loops -= 1;
                self.vars.truncate(mark);
                format!("{pad}for {x} in {list} {{\n{body}{pad}}}\n")
            }
            21 => {
                // The counter is not a variable the body can assign.
                let k = self.name("k");
                let limit = self.rng.range(1, 4);
                let mark = self.vars.len();
                self.declare(&k, Int, true);
                self.vars.last_mut().expect("just declared").locked = true;
                self.loops += 1;
                let body = self.block(indent + 1, depth - 1, 2);
                self.loops -= 1;
                self.vars.truncate(mark);
                format!(
                    "{pad}var {k} = 0\n{pad}while {k} < {limit} {{\n{inner}{k} += 1\n{body}{pad}}}\n"
                )
            }
            22 => {
                let subject = self.expr(Shape, 2);
                let mark = self.vars.len();
                let dot = self.block(indent + 2, depth - 1, 1);
                let r = self.name("r");
                self.declare(&r, Int, false);
                let circle = self.block(indent + 2, depth - 1, 1);
                self.vars.truncate(mark);
                let (s, n) = (self.name("s"), self.name("n"));
                self.declare(&s, Str, false);
                self.declare(&n, Int, false);
                let label = self.block(indent + 2, depth - 1, 1);
                self.vars.truncate(mark);
                if self.rng.chance(40) {
                    // An alternative of `|` binds nothing.
                    return format!(
                        "{pad}match {subject} {{\n{inner}Dot | Circle(_) => {{\n{dot}{inner}}}\n{inner}Label({s}, {n}) => {{\n{label}{inner}}}\n{pad}}}\n"
                    );
                }
                format!(
                    "{pad}match {subject} {{\n{inner}Dot => {{\n{dot}{inner}}}\n{inner}Circle({r}) => {{\n{circle}{inner}}}\n{inner}Label({s}, {n}) => {{\n{label}{inner}}}\n{pad}}}\n"
                )
            }
            23 => {
                let opt = *self.rng.pick(&[OptInt, OptStr, OptPair, Opt2]);
                let subject = self.expr(opt, 2);
                let mark = self.vars.len();
                let inside = self.inside_some(opt, "o");
                let body = self.block(indent + 1, depth - 1, 2);
                self.vars.truncate(mark);
                format!("{pad}if let Some({inside}) = {subject} {{\n{body}{pad}}}\n")
            }
            24 => {
                let opt = *self.rng.pick(&[OptInt, OptStr, OptPair, Opt2]);
                let subject = self.expr(opt, 2);
                let out = self.leave(&inner);
                let inside = self.inside_some(opt, "e");
                format!("{pad}let Some({inside}) = {subject} else {{\n{out}{pad}}}\n")
            }
            25 => match self.rng.below(3) {
                0 => {
                    let subject = self.expr(Trio, 2);
                    let (a, b, c) = (self.name("a"), self.name("b"), self.name("c"));
                    self.declare(&a, Str, false);
                    self.declare(&b, OptInt, false);
                    self.declare(&c, Float, false);
                    format!("{pad}let ({a}, {b}, {c}) = {subject}\n")
                }
                1 => {
                    let subject = self.expr(Wide, 2);
                    let (a, b, c) = (self.name("a"), self.name("b"), self.name("c"));
                    self.declare(&a, Int, false);
                    self.declare(&b, OptInt, false);
                    self.declare(&c, Str, false);
                    format!("{pad}let ({a}, _, {b}, {c}) = {subject}\n")
                }
                _ => {
                    let subject = self.expr(Pair, 2);
                    let (a, b) = (self.name("a"), self.name("b"));
                    self.declare(&a, Int, false);
                    self.declare(&b, Str, false);
                    format!("{pad}let ({a}, {b}) = {subject}\n")
                }
            },
            26 | 27 => {
                let subject = self.expr(ResPair, 2);
                // Some of them test a number inside the pair, which leaves
                // other pairs for a last arm.
                let literal = self.rng.chance(30);
                let mark = self.vars.len();
                let first = if literal {
                    "0 | 1".to_string()
                } else {
                    let a = self.name("a");
                    self.declare(&a, Int, false);
                    a
                };
                let b = self.name("b");
                self.declare(&b, Str, false);
                let ok = self.block(indent + 2, depth - 1, 1);
                self.vars.truncate(mark);
                let e = self.name("e");
                self.declare(&e, Str, false);
                let err = self.block(indent + 2, depth - 1, 1);
                self.vars.truncate(mark);
                let other = if literal {
                    let other = self.block(indent + 2, depth - 1, 1);
                    format!("{inner}_ => {{\n{other}{inner}}}\n")
                } else {
                    String::new()
                };
                format!(
                    "{pad}match {subject} {{\n{inner}Ok(({first}, {b})) => {{\n{ok}{inner}}}\n{inner}Err({e}) => {{\n{err}{inner}}}\n{other}{pad}}}\n"
                )
            }
            _ => {
                let subject = self.expr(Opt2, 2);
                let mark = self.vars.len();
                let n = self.name("n");
                self.declare(&n, Int, false);
                let both = self.block(indent + 2, depth - 1, 1);
                self.vars.truncate(mark);
                let some = self.block(indent + 2, depth - 1, 1);
                let none = self.block(indent + 2, depth - 1, 1);
                format!(
                    "{pad}match {subject} {{\n{inner}Some(Some({n})) => {{\n{both}{inner}}}\n{inner}Some(None) => {{\n{some}{inner}}}\n{inner}None => {{\n{none}{inner}}}\n{pad}}}\n"
                )
            }
        }
    }

    /// The pattern for what a `Some` of the given option type holds, with
    /// its names declared.
    fn inside_some(&mut self, opt: T, prefix: &str) -> String {
        match opt {
            OptPair => {
                let (a, b) = (self.name(prefix), self.name(prefix));
                self.declare(&a, Int, false);
                self.declare(&b, Str, false);
                format!("({a}, {b})")
            }
            Opt2 if self.rng.chance(50) => {
                let n = self.name(prefix);
                self.declare(&n, Int, false);
                format!("Some({n})")
            }
            _ => {
                let item = match opt {
                    OptInt => Int,
                    OptStr => Str,
                    _ => OptInt,
                };
                let v = self.name(prefix);
                self.declare(&v, item, false);
                v
            }
        }
    }

    // ---- Functions ----

    fn function(&mut self) -> String {
        let name = format!("f{}", self.funcs.len());
        let ret = self.any_type();
        let count = self.rng.below(4);
        let params: Vec<T> = (0..count).map(|_| self.any_type()).collect();
        self.vars.clear();
        self.ret = Some(ret);
        let mut header = Vec::new();
        for ty in &params {
            let p = self.name("a");
            self.declare(&p, *ty, false);
            header.push(format!("{p}: {}", ty.name()));
        }
        let statements = self.rng.range(1, 6);
        let mut body = String::new();
        for _ in 0..statements {
            body += &self.stmt(1, 2);
        }
        let result = self.bound(ret, 3);
        self.vars.clear();
        self.funcs.push(Func {
            name: name.clone(),
            params,
            ret,
        });
        format!(
            "fn {name}({}) -> {} {{\n{body}  {result}\n}}\n",
            header.join(", "),
            ret.name()
        )
    }

    fn main(&mut self) -> String {
        self.vars.clear();
        self.ret = None;
        self.in_main = true;
        let mut body = String::new();
        // First a list of strings, a list of pairs and a struct, each
        // holding strings that are counted, and a read from each: this
        // part of every program runs.
        for from in [Strs, Pairs, Hold] {
            let value = match from {
                Strs => format!(
                    "[{}, {}, {}]",
                    self.counted(Str),
                    self.counted(Str),
                    self.counted(Str)
                ),
                Pairs => format!(
                    "[{}, {}, {}]",
                    self.counted(Pair),
                    self.counted(Pair),
                    self.counted(Pair)
                ),
                _ => format!(
                    "Hold(pair: {}, opt: {}, res: {}, trio: {})",
                    self.counted(Pair),
                    self.counted(OptStr),
                    self.counted(Res),
                    self.counted(Trio)
                ),
            };
            let name = self.name("r");
            // Sometimes a variable that the read may be followed by an
            // assignment to.
            let mutable = self.rng.chance(30);
            let word = if mutable { "var" } else { "let" };
            body += &format!("  {word} {name}: {} = {value}\n", from.name());
            self.declare(&name, from, mutable);
            body += &self.read_from("  ", from, &name);
        }
        body += &self.deep("  ");
        for _ in 0..self.rng.range(4, 14) {
            body += &self.stmt(1, 3);
        }
        // Everything still in scope is printed at the end.
        let names: Vec<String> = self.vars.iter().map(|v| v.name.clone()).collect();
        for name in names {
            body += &format!("  w.out.print(\"{name} = {{{name}}}\")\n");
        }
        format!("fn main(w: World) {{\n{body}}}\n")
    }
}
