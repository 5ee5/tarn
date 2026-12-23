//! Programs whose types grow without any recursion: the input for testing
//! the limit on the size of a type (SPEC 16).
//!
//! A type has *parts*: itself, and the parts of the types inside it. Thirty
//! bindings that each pair the one before make a type of 2^31 parts from
//! thirty lines, and a checker that held such a type would not come back.
//! [`growing`] has that program and the others that were found to do the
//! same in another way; [`chain`] makes random ones and knows, by counting
//! for itself, which of their types is the first that is too large.

use super::Rng;

/// The most parts a type may have.
pub const MAX_PARTS: usize = 10_000;

/// A function `main` with a first statement and `steps` more, the `i`-th
/// of them made by `step(i)`.
fn steps(before: &str, first: &str, steps: usize, step: impl Fn(usize) -> String) -> String {
    let mut text = format!("{before}fn main(w: World) {{\n  {first}\n");
    for i in 1..=steps {
        text += &format!("  {}\n", step(i));
    }
    text + "  w.out.print(\"done\")\n}\n"
}

/// `let a1 = (a0, a0)` and so on up to `a{n}`, a type of `2^(n+1) - 1`
/// parts, as the statements of a function.
pub fn doubling(n: usize) -> String {
    let mut text = String::from("  let a0 = 1\n");
    for i in 1..=n {
        text += &format!("  let a{i} = (a{}, a{})\n", i - 1, i - 1);
    }
    text
}

/// Programs in which a type doubles thirty times, each in another way, with
/// a name for each. Every one of them has exactly one place where a type
/// is first too large, so the checker has one error for it, and quickly.
pub fn growing() -> Vec<(&'static str, String)> {
    const N: usize = 30;
    let pair = "fn pair[T](x: T) -> (T, T) => (x, x)\n\n";
    let two = "struct Two[A, B] {\n  a: A\n  b: B\n}\n\n";
    let p = |i: usize| i - 1;
    let nested = |open: &str, inner: &str| format!("{}{inner}{}", open.repeat(N), ")".repeat(N));
    let in_fn = |before: &str, head: &str, lines: String, tail: &str| {
        format!("{before}{head}{lines}{tail}\nfn main() {{}}\n")
    };
    let bindings = |indent: &str, step: &dyn Fn(usize) -> String| {
        (1..=N)
            .map(|i| format!("{indent}{}\n", step(i)))
            .collect::<String>()
    };
    vec![
        (
            "bindings of tuples",
            steps("", "let a0 = 1", N, |i| {
                format!("let a{i} = (a{0}, a{0})", p(i))
            }),
        ),
        (
            "calls inside each other",
            format!(
                "{pair}fn main(w: World) {{\n  let a = {}\n  w.out.print(\"done\")\n}}\n",
                nested("pair(", "1")
            ),
        ),
        (
            "bindings of calls",
            steps(pair, "let a0 = 1", N, |i| {
                format!("let a{i} = pair(a{})", p(i))
            }),
        ),
        (
            "a struct with two type arguments",
            steps(two, "let a0 = 1", N, |i| {
                format!("let a{i} = Two(a: a{0}, b: a{0})", p(i))
            }),
        ),
        (
            "a struct from a function",
            steps(
                &format!("{two}fn dup[T](x: T) -> Two[T, T] => Two(a: x, b: x)\n\n"),
                "let a0 = 1",
                N,
                |i| format!("let a{i} = dup(a{})", p(i)),
            ),
        ),
        (
            "an enum from a function",
            steps(
                "enum Either[A, B] {\n  Left(A)\n  Right(B)\n}\n\nfn both[T](x: T) -> Either[T, T] => Left(x)\n\n",
                "let a0 = 1",
                N,
                |i| format!("let a{i} = both(a{})", p(i)),
            ),
        ),
        (
            "a result from a function",
            steps(
                "fn both[T](x: T) -> Result[T, T] => Ok(x)\n\n",
                "let a0 = 1",
                N,
                |i| format!("let a{i} = both(a{})", p(i)),
            ),
        ),
        (
            "a result from two branches",
            steps("", "let a0 = 1", N, |i| {
                format!(
                    "let a{i} = if true {{ Ok(a{0}) }} else {{ Err(a{0}) }}",
                    p(i)
                )
            }),
        ),
        (
            "options of tuples",
            steps("", "let a0 = Some(1)", N, |i| {
                format!("let a{i} = Some((a{0}, a{0}))", p(i))
            }),
        ),
        (
            "lambdas that hold lambdas",
            steps("", "let a0 = fn() => 1", N, |i| {
                format!("let a{i} = fn() => (a{0}, a{0})", p(i))
            }),
        ),
        (
            "lambdas that call lambdas",
            steps("", "let a0 = fn() => 1", N, |i| {
                format!("let a{i} = fn() => (a{0}(), a{0}())", p(i))
            }),
        ),
        (
            "lambdas with parameters",
            steps("", "let a0 = fn(x: Int) => x", N, |i| {
                format!("let a{i} = fn(f: fn(Int) -> Int) => (a{0}, a{0})", p(i))
            }),
        ),
        (
            "lambdas whose parameter is not written",
            steps("", "let a0 = fn(x) => x + 1", N, |i| {
                format!("let a{i} = fn(x) => (a{0}(x), a{0}(x))", p(i))
            }),
        ),
        (
            "inside a lambda whose parameter is not known yet",
            format!(
                "fn main(w: World) {{\n  let f = fn(x) {{\n    let a0 = x\n{}    0\n  }}\n  let n = f(1)\n  w.out.print(\"done\")\n}}\n",
                bindings("    ", &|i| format!("let a{i} = (a{0}, a{0})", p(i)))
            ),
        ),
        (
            "functions that return functions",
            steps(
                "fn later[T](x: T) -> fn() -> (T, T) => fn() => (x, x)\n\n",
                "let a0 = 1",
                N,
                |i| format!("let a{i} = later(a{})", p(i)),
            ),
        ),
        (
            "a function used as a value",
            steps(pair, "let a0 = 1", N, |i| {
                format!("let f{i} = pair\n  let a{i} = f{i}(a{})", p(i))
            }),
        ),
        (
            "lists of tuples",
            steps("", "let a0 = [1]", N, |i| {
                format!("let a{i} = [(a{0}, a{0})]", p(i))
            }),
        ),
        (
            "elements of lists",
            steps("", "let a0 = [1]", N, |i| {
                format!("let a{i} = [(a{0}[0], a{0}[0])]", p(i))
            }),
        ),
        (
            "maps",
            steps("", "let a0 = 1", N, |i| {
                format!("let a{i} = [a{0}: a{0}]", p(i))
            }),
        ),
        (
            "maps from a function",
            steps(
                "fn one[T](x: T) -> Map[T, T] {\n  let m = Map.new()\n  m.set(x, x)\n  m\n}\n\n",
                "let a0 = 1",
                N,
                |i| format!("let a{i} = one(a{})", p(i)),
            ),
        ),
        (
            "a field that is larger than its struct",
            steps(
                "struct D[T] {\n  x: (T, T)\n}\n\nfn mk[T](x: T) -> D[T] => D(x: (x, x))\n\n",
                "let a0 = mk(1)",
                N,
                |i| format!("let a{i} = mk(a{}.x)", p(i)),
            ),
        ),
        (
            "a method that is called on its own result",
            format!(
                "struct Box[T] {{\n  v: T\n}}\n\nfn Box[T].pairs(self) -> Box[(T, T)] => Box(v: (self.v, self.v))\n\nfn main(w: World) {{\n  let a = Box(v: 1){}\n  w.out.print(\"done\")\n}}\n",
                ".pairs()".repeat(N)
            ),
        ),
        (
            "a field that is a function",
            in_fn(
                "struct Lazy[T] {\n  value: T\n  next: fn() -> Lazy[(T, T)]\n}\n\n",
                "fn go(l: Lazy[Int]) -> Int {\n  let a0 = l\n",
                bindings("  ", &|i| format!("let a{i} = (a{}.next)()", p(i))),
                "  0\n}\n",
            ),
        ),
        (
            "bindings of patterns",
            steps("", "let a0 = 1", N, |i| {
                format!("let (a{i}, b{i}) = ((a{0}, a{0}), 0)", p(i))
            }),
        ),
        (
            "what a match gives",
            steps("", "let a0 = 1", N, |i| {
                format!("let a{i} = match (a{0}, a{0}) {{\n    p => p\n  }}", p(i))
            }),
        ),
        (
            "what a variant holds",
            in_fn(
                "enum E[T] {\n  A(fn() -> E[(T, T)], T)\n  B\n}\n\n",
                "fn f(e: E[Int]) -> Int {\n  let a0 = e\n",
                bindings("  ", &|i| {
                    format!(
                        "let a{i} = match a{} {{\n    A(next, _) => next()\n    B => {{\n      return 0\n    }}\n  }}",
                        p(i)
                    )
                }),
                "  0\n}\n",
            ),
        ),
        (
            "`if let` inside `if let`",
            format!(
                "fn main(w: World) {{\n  let a0 = 1\n{}  w.out.print(\"done\")\n{}}}\n",
                bindings("  ", &|i| format!(
                    "if let Some(a{i}) = Some((a{0}, a{0})) {{",
                    p(i)
                )),
                "  }\n".repeat(N)
            ),
        ),
        (
            "loops inside loops",
            format!(
                "fn main(w: World) {{\n  let a0 = 1\n{}  w.out.print(\"done\")\n{}}}\n",
                bindings("  ", &|i| format!("for a{i} in [(a{0}, a{0})] {{", p(i))),
                "  }\n".repeat(N)
            ),
        ),
        (
            "results passed up with `?`",
            in_fn(
                "fn step[T](x: T) -> Result[(T, T), Str] => Ok((x, x))\n\n",
                "fn go() -> Result[Int, Str] {\n  let a0 = 1\n",
                bindings("  ", &|i| format!("let a{i} = step(a{})?", p(i))),
                "  Ok(0)\n}\n",
            ),
        ),
        (
            "tuples with their own text",
            steps("", "let a0 = 1", N, |i| {
                format!("let a{i} = (a{0}, \"{{a{0}}}\", a{0})", p(i))
            }),
        ),
        (
            "tuples with a comparison",
            steps("", "let a0 = 1", N, |i| {
                format!("let a{i} = (a{0}, a{0} == a{0}, a{0})", p(i))
            }),
        ),
        (
            "tuples with a part of themselves",
            steps("", "let a0 = (1, 2)", N, |i| {
                format!("let a{i} = ((a{0}, a{0}), a{0}.0)", p(i))
            }),
        ),
        (
            "tuples of ten",
            steps("", "let a0 = 1", 8, |i| {
                format!("let a{i} = ({})", vec![format!("a{}", p(i)); 10].join(", "))
            }),
        ),
        (
            "inside a generic function",
            in_fn(
                "",
                "fn g[T](x: T) -> Int {\n  let a0 = x\n",
                bindings("  ", &|i| format!("let a{i} = (a{0}, a{0})", p(i))),
                "  0\n}\n",
            ),
        ),
        (
            "inside a test",
            format!(
                "test \"grows\" {{\n  let a0 = 1\n{}}}\n",
                bindings("  ", &|i| format!("let a{i} = (a{0}, a{0})", p(i)))
            ),
        ),
        (
            "tuples of something not known yet",
            format!(
                "fn main(w: World) {{\n  let a0 = None\n{}  let b: Int? = a0\n  w.out.print(\"done\")\n}}\n",
                bindings("  ", &|i| format!("let a{i} = (a{0}, a{0})", p(i)))
            ),
        ),
        (
            "a list whose elements are known later",
            format!(
                "fn main(w: World) {{\n  let xs = []\n  let p0 = (xs, xs)\n{}  xs.push(((1, 2), (3, 4)))\n  w.out.print(\"done\")\n}}\n",
                (1..=10)
                    .map(|i| format!("  let p{i} = (p{0}, p{0})\n", i - 1))
                    .collect::<String>()
            ),
        ),
        ("type arguments that are worked out together", {
            let params: Vec<String> = (0..=N).map(|i| format!("A{i}")).collect();
            let firsts: Vec<String> = (1..=N).map(|i| format!("A{i}")).collect();
            let seconds: Vec<String> = (0..N).map(|i| format!("(A{i}, A{i})")).collect();
            format!(
                "fn mk[{}](z: A0) -> (({}), ({})) => panic(\"no\")\n\nfn same[T](p: (T, T)) {{}}\n\nfn main(w: World) {{\n  same(mk(1))\n  w.out.print(\"done\")\n}}\n",
                params.join(", "),
                firsts.join(", "),
                seconds.join(", ")
            )
        }),
        (
            "a function applied to its own result",
            format!(
                "{pair}fn apply[A, B](f: fn(A) -> B, x: A) -> B => f(x)\n\nfn main(w: World) {{\n  let a = {}\n  w.out.print(\"done\")\n}}\n",
                nested("apply(pair, ", "1")
            ),
        ),
        (
            "a type that is written",
            format!(
                "fn f(x: ({})) {{}}\n\nfn main() {{}}\n",
                vec!["Int"; MAX_PARTS].join(", ")
            ),
        ),
        (
            "a field type that is written",
            format!(
                "struct S {{\n  x: ({})\n}}\n\nfn main() {{}}\n",
                vec!["(Int, Int, Int, Int)"; 2500].join(", ")
            ),
        ),
    ]
}

/// Programs in which a type is small where it is written and too large in
/// an instance: nine thousand times a type argument of 8191 parts. Each has
/// one error, though no type in them could be held.
pub fn wide() -> Vec<(&'static str, String)> {
    let values = vec!["t"; 9000].join(", ");
    let types = vec!["T"; 9000].join(", ");
    let main = |body: &str| {
        format!(
            "fn main(w: World) {{\n{}{body}  w.out.print(\"done\")\n}}\n",
            doubling(12)
        )
    };
    vec![
        (
            "a local of a generic function",
            format!("fn wide[T](t: T) -> Int {{\n  let x = ({values})\n  0\n}}\n\n")
                + &main("  let n = wide(a12)\n"),
        ),
        (
            "a local of a lambda in a generic function",
            format!(
                "fn wide[T](t: T) -> Int {{\n  let f = fn() {{\n    let x = ({values})\n  }}\n  f()\n  0\n}}\n\n"
            ) + &main("  let n = wide(a12)\n"),
        ),
        (
            "the result of a generic function",
            format!("fn wide[T](t: T) -> ({types}) => ({values})\n\n")
                + &main("  let n = wide(a12)\n"),
        ),
        (
            "a field that is given",
            format!("struct S[T] {{\n  x: ({types})?\n  y: T\n}}\n\n")
                + &main("  let s = S(x: None, y: a12)\n"),
        ),
        (
            "a field that is read",
            format!(
                "struct S[T] {{\n  x: ({types})?\n  y: T\n}}\n\nfn mk[T](t: T) -> S[T] => panic(\"no\")\n\n"
            ) + &main("  let x = mk(a12).x\n"),
        ),
        (
            "a variant that is matched",
            format!("enum E[T] {{\n  A(({types}))\n  B(T)\n}}\n\n")
                + &main(
                    "  match B(a12) {\n    A(x) => w.out.print(\"a\")\n    B(_) => w.out.print(\"b\")\n  }\n",
                ),
        ),
        (
            "a variant that nothing uses",
            format!("enum E[T] {{\n  A(({types}))\n  B(T)\n}}\n\n") + &main("  let e = B(a12)\n"),
        ),
        (
            "the result of a method",
            format!("struct S[T] {{\n  y: T\n}}\n\nfn S[T].all(self) -> ({types})? => None\n\n")
                + &main("  let x = S(y: a12).all()\n"),
        ),
        (
            "a type argument in a generic function",
            format!(
                "fn id[U](u: U?) -> Int => 0\n\nfn wide[T](t: T) -> Int {{\n  let none: ({types})? = None\n  id(none)\n}}\n\n"
            ) + &main("  let n = wide(a12)\n"),
        ),
        (
            "a type that is only expected",
            format!("fn f[T](x: T, y: ({types})) -> Int => 0\n\n") + &main("  let n = f(a12, 5)\n"),
        ),
    ]
}

/// How many parts the type of a binding has: `fixed`, and for each list
/// whose elements are not known yet (a *hole*) the parts of an element so
/// many `times`.
#[derive(Clone)]
struct Size {
    fixed: usize,
    times: Vec<usize>,
}

/// A random program of bindings that are each made of the one before, and
/// the verdict on it: nothing if no type in it has more than [`MAX_PARTS`]
/// parts, and otherwise the sizes that the one error may name. The program
/// ends where the first type is too large.
///
/// Some of the bindings are lists of nothing, whose elements are pushed
/// later: until then each such list counts as two parts, and the push makes
/// every type with the list in it larger at once. Any of them that is then
/// too large may be the one that is reported.
pub fn chain(rng: &mut Rng) -> (String, Vec<usize>) {
    let before = "struct Both[A, B] {\n  a: A\n  b: B\n}\n\nfn pair[T](x: T) -> (T, T) => (x, x)\n\nfn wrap[T](x: T) -> List[T] => [x]\n\n";
    let mut text = format!("{before}fn main(w: World) {{\n  let a0 = 1\n");
    // The bindings `a0`, `a1`, ...; the holes `h0`, `h1`, ... and whether
    // each has its elements; and for each hole its own size.
    let mut sizes = vec![Size {
        fixed: 1,
        times: Vec::new(),
    }];
    let mut filled: Vec<bool> = Vec::new();
    let mut over: Vec<usize> = Vec::new();
    // What an element of each hole counts: one part, while it is not known.
    let total = |s: &Size| s.fixed + s.times.iter().sum::<usize>();
    let steps = rng.range(6, 50);
    for _ in 0..steps {
        let last = sizes.len() - 1;
        let s = sizes[last].clone();
        let holes = filled.len();
        let scaled = |k: usize, extra: usize| Size {
            fixed: k * s.fixed + extra,
            times: s.times.iter().map(|t| k * t).collect(),
        };
        let next = sizes.len();
        // A list gets its elements late, more often than not: when it is
        // in the last type many times, which then all grow at once.
        let late = rng.below(4) == 0;
        let open: Vec<usize> = (0..holes)
            .filter(|h| !filled[*h] && (late || s.times[*h] >= 64))
            .collect();
        let (line, size) = match rng.below(14) {
            0 | 1 => (format!("(a{last}, a{last})"), scaled(2, 1)),
            2 => (format!("pair(a{last})"), scaled(2, 1)),
            3 => (format!("Both(a: a{last}, b: a{last})"), scaled(2, 1)),
            4 => (format!("(a{last}, a{last}, a{last})"), scaled(3, 1)),
            5 => (format!("[a{last}]"), scaled(1, 1)),
            6 => (format!("wrap(a{last})"), scaled(1, 1)),
            7 => (format!("Some(a{last})"), scaled(1, 1)),
            8 => (format!("(a{last}, \"s\")"), scaled(1, 2)),
            // A list of nothing yet, beside what there is.
            9 | 10 if holes < 5 => {
                text += &format!("  let h{holes} = []\n");
                filled.push(false);
                for size in &mut sizes {
                    size.times.push(0);
                }
                // The tuple, what there is, and `List[_]`: two parts for
                // now, of which one is the element.
                let mut size = scaled(1, 2);
                size.times.push(1);
                (format!("(a{last}, h{holes})"), size)
            }
            // The elements of a list become known: a binding from before
            // the list, so that the list is not inside its own elements.
            11 | 12 if !open.is_empty() => {
                let hole = *rng.pick(&open);
                let from: Vec<usize> = (0..sizes.len())
                    .filter(|i| sizes[*i].times[hole] == 0)
                    .collect();
                // Or a tuple of numbers, or of such tuples: 3, 9 or 73
                // parts for every time the list is in a type.
                let ints = |n: usize| format!("({})", vec!["1"; n].join(", "));
                let (element, e) = match rng.below(4) {
                    0 => {
                        let element = *rng.pick(&from);
                        (format!("a{element}"), sizes[element].clone())
                    }
                    n => {
                        let (element, parts) = match n {
                            1 => (ints(2), 3),
                            2 => (ints(8), 9),
                            _ => (format!("({})", vec![ints(8); 8].join(", ")), 73),
                        };
                        let e = Size {
                            fixed: parts,
                            times: vec![0; holes],
                        };
                        (element, e)
                    }
                };
                text += &format!("  h{hole}.push({element})\n");
                filled[hole] = true;
                // The list itself, `let h = []`, is a place too.
                let mut grown: Vec<usize> = vec![total(&e) + 1];
                for size in &mut sizes {
                    // Each time the element was one part, it is `e` now.
                    let times = std::mem::take(&mut size.times[hole]);
                    size.fixed += times * e.fixed;
                    for (t, et) in size.times.iter_mut().zip(&e.times) {
                        *t += times * et;
                    }
                    grown.push(total(size));
                }
                over = grown.into_iter().filter(|n| *n > MAX_PARTS).collect();
                if !over.is_empty() {
                    break;
                }
                continue;
            }
            _ => (format!("(a{last}, 1)"), scaled(1, 2)),
        };
        text += &format!("  let a{next} = {line}\n");
        let parts = total(&size);
        sizes.push(size);
        if parts > MAX_PARTS {
            over = vec![parts];
            break;
        }
    }
    // A list with no elements at the end would be of no type at all.
    for (hole, filled) in filled.iter().enumerate() {
        if !filled {
            text += &format!("  h{hole}.push(1)\n");
        }
    }
    text += "  w.out.print(\"done\")\n}\n";
    (text, over)
}
