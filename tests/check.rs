//! The type checker on programs that are right: the standard library, the
//! examples, and small programs that each lean on one rule of the
//! specification.

mod support;

use std::path::Path;

use support::{large, tarn_files, verify};
use tarn::check;
use tarn::diag;
use tarn::source::SourceMap;

/// Checks `text` as a program and returns what the checker reported.
fn errors(text: &str) -> String {
    let mut map = SourceMap::new();
    let mut checked = check::check(&mut map, "test.tarn", text, &|_| None);
    let rendered = diag::render_all(&checked.diags, &map, false);
    if checked.diags.is_empty() {
        verify(&mut checked.program).expect("a checked program is complete");
    }
    rendered
}

#[track_caller]
fn accepts(text: &str) {
    let got = errors(text);
    assert!(
        got.is_empty(),
        "unexpected errors:\n{got}\n--- program ---\n{text}"
    );
}

#[track_caller]
fn rejects(text: &str, message: &str) {
    let got = errors(text);
    assert!(
        got.contains(message),
        "expected an error containing {message:?}, got:\n{got}\n--- program ---\n{text}"
    );
}

#[test]
fn the_standard_library_has_no_errors() {
    accepts("use std.json\nuse std.path\nuse std.args\n\nfn main() {}\n");
}

#[test]
fn the_examples_type_check() {
    let files = tarn_files(Path::new("examples"));
    assert!(files.len() >= 15);
    for file in files {
        let mut map = SourceMap::new();
        let mut checked = check::check_file(&mut map, &file).expect("read");
        let rendered = diag::render_all(&checked.diags, &map, false);
        assert!(rendered.is_empty(), "{}:\n{rendered}", file.display());
        verify(&mut checked.program).unwrap_or_else(|e| panic!("{}:\n{e}", file.display()));
    }
}

#[test]
fn a_program_has_an_entry_only_with_a_main() {
    let mut map = SourceMap::new();
    let with = check::check(&mut map, "a.tarn", "fn main() {}\n", &|_| None);
    assert!(with.has_main && with.program.entry.is_some());
    let without = check::check(&mut map, "b.tarn", "fn helper() {}\n", &|_| None);
    assert!(!without.has_main && without.program.entry.is_none() && without.diags.is_empty());
}

#[test]
fn tests_are_collected_in_order() {
    let mut map = SourceMap::new();
    let text = "test \"one\" {\n  assert true\n}\n\ntest \"two\" {\n  assert 1 == 1, \"math\"\n}\n";
    let checked = check::check(&mut map, "t.tarn", text, &|_| None);
    assert!(checked.diags.is_empty());
    let names: Vec<&str> = checked
        .program
        .tests
        .iter()
        .map(|t| t.name.as_str())
        .collect();
    assert_eq!(names, ["one", "two"]);
}

#[test]
fn main_may_take_the_world_and_return_a_status_or_a_result() {
    accepts("fn main() {}\n");
    accepts("fn main(w: World) {\n  w.out.print(\"hi\")\n}\n");
    accepts("fn main() -> Int => 3\n");
    accepts(
        "fn main(w: World) -> Result[(), Str] {\n  let text = w.fs.read(\"a\")?\n  w.out.print(text)\n  Ok(())\n}\n",
    );
    rejects(
        "fn main(a: Int) {}\n",
        "`main` takes no parameters, or one `World`",
    );
}

#[test]
fn literals_take_the_type_that_is_expected() {
    accepts("fn f() -> List[Float] => []\n");
    accepts("fn f() -> Map[Str, Int] => [:]\n");
    accepts("fn f() -> Int? => None\n");
    accepts("fn f() -> Result[Int, Str] => Ok(1)\n");
    accepts("fn f() -> List[Int?] => [None, Some(1)]\n");
    accepts("fn f() -> Int {\n  let xs = []\n  xs.push(1)\n  xs.len()\n}\n");
    accepts("fn f() -> Int {\n  let m = [:]\n  m[\"a\"] = 1\n  m.len()\n}\n");
}

#[test]
fn generic_functions_are_inferred_from_arguments_and_results() {
    let id = "fn id[T](x: T) -> T => x\n";
    accepts(&format!("{id}fn f() -> Int => id(1)\n"));
    accepts(&format!("{id}fn f() -> Str => id(id(\"a\"))\n"));
    accepts(&format!("{id}fn f() -> List[Float] => id([])\n"));
    accepts(
        "fn pair[A, B](a: A, b: B) -> (A, B) => (a, b)\nfn f() -> (Int, Str) => pair(1, \"a\")\n",
    );
    accepts("fn f(xs: List[Int]) -> List[Str] => xs.map(fn(x) => \"{x}\")\n");
    accepts("fn f(xs: List[Int]) -> Int => xs.fold(0, fn(a, b) => a + b)\n");
    accepts(
        "fn f(xs: List[Str]) -> List[Int] => xs.filter(fn(s) => s.len() > 1).map(fn(s) => s.len())\n",
    );
}

#[test]
fn generic_types_carry_their_arguments() {
    let stack = "struct Stack[T] {\n  items: List[T]\n}\n\nfn Stack[T].new() -> Stack[T] => Stack(items: [])\n\nfn Stack[T].push(self, x: T) {\n  self.items.push(x)\n}\n\nfn Stack[T].top(self) -> T? => self.items.last()\n\n";
    accepts(&format!(
        "{stack}fn f() -> Int? {{\n  let s = Stack.new()\n  s.push(1)\n  s.top()\n}}\n"
    ));
    accepts(&format!("{stack}fn f() -> Stack[Str] => Stack.new()\n"));
    rejects(
        &format!("{stack}fn f() -> Str? {{\n  let s = Stack.new()\n  s.push(1)\n  s.top()\n}}\n"),
        "expected `Str?`, found `Int?`",
    );
}

/// SPEC 5.7: a program must need only finitely many instances of its
/// generic functions and types.
#[test]
fn generic_recursion_may_not_grow_its_types() {
    let grows = "with a type that grows every time";
    // The same instance, or finitely many.
    accepts("fn f[T](n: Int, x: T) -> Int => if n == 0 { 0 } else { f(n - 1, x) }\n");
    accepts("fn f[A, B](n: Int, a: A, b: B) -> Int => if n == 0 { 0 } else { f(n - 1, b, a) }\n");
    accepts("fn f[T](n: Int, x: T) -> Int => if n == 0 { 0 } else { f(n - 1, [n]) }\n");
    accepts("fn f[A, B](n: Int, a: A, b: B) -> Int => if n == 0 { 0 } else { f(n - 1, a, [a]) }\n");
    accepts(
        "fn f[T](n: Int, x: T) -> Int => if n == 0 { 0 } else { g(n - 1, [x]) }\nfn g[T](n: Int, x: T) -> Int => if n == 0 { 0 } else { f(n - 1, n) }\n",
    );
    accepts("fn f[T](xs: List[T]) -> List[List[T]] => xs.map(fn(x) => [x])\n");
    accepts("enum Tree[T] {\n  Leaf\n  Node(Tree[T], T, Tree[T])\n}\n");
    accepts("struct A[T] {\n  b: B[T]?\n}\n\nstruct B[T] {\n  a: A[T]?\n  more: A[Int]?\n}\n");
    accepts("struct Twice[T] {\n  inner: List[(T, T)]\n  next: Twice[T]?\n}\n");

    // One more level on every round.
    rejects(
        "fn f[T](n: Int, x: T) -> Int => if n == 0 { 0 } else { f(n - 1, [x]) }\n",
        "`f` calls itself with a type that grows every time",
    );
    rejects(
        "fn f[T](n: Int, x: T) -> Int => if n == 0 { 0 } else { f(n - 1, Some(x)) }\n",
        "`T` becomes `T?` here",
    );
    rejects(
        "fn f[T](n: Int, x: T) -> Int => if n == 0 { 0 } else { f(n - 1, fn() => x) }\n",
        "`f[T]` needs `f[fn() -> T]`, which needs `f[fn() -> fn() -> T]`, and so on without end",
    );
    rejects(
        "fn f[A, B](n: Int, a: A, b: B) -> Int => if n == 0 { 0 } else { f(n - 1, b, [a]) }\n",
        grows,
    );
    rejects(
        "fn f[T](n: Int, x: T) -> Int => if n == 0 { 0 } else { g(n - 1, [x]) }\nfn g[T](n: Int, x: T) -> Int => if n == 0 { 0 } else { f(n - 1, x) }\n",
        "`f` and `g` call each other with a type that grows every time",
    );
    // In a lambda, as a value, in a method, in a test.
    rejects(
        "fn f[T](n: Int, x: T) -> List[Int] => [n].map(fn(m) => f(m, [x]).len())\n",
        grows,
    );
    rejects(
        "fn f[T](n: Int, x: T) -> Int {\n  let g: fn(Int, List[T]) -> Int = f\n  g(n, [x])\n}\n",
        "`f` uses itself with a type that grows every time",
    );
    rejects(
        "struct S[T] {\n  x: T\n}\n\nfn S[T].deeper(self, n: Int) -> Int => if n == 0 { 0 } else { S(x: self).deeper(n - 1) }\n",
        "`S.deeper` calls itself",
    );
    // Types.
    rejects(
        "struct Nest[T] {\n  next: Nest[List[T]]?\n}\n",
        "`Nest` contains itself with a type that grows every time",
    );
    rejects(
        "enum E[T] {\n  End\n  More(List[F[T]])\n}\n\nstruct F[T] {\n  e: E[(T, Int)]\n}\n",
        "`F` and `E` contain each other",
    );
    // One message for one fault, whatever else uses the function.
    let got = errors(
        "fn f[T](n: Int, x: T) -> Int => if n == 0 { 0 } else { f(n - 1, [x]) }\nfn g[T](x: T) -> Int => f(1, x) + f(2, [x])\nfn main() -> Int => g(1)\n",
    );
    assert_eq!(got.matches("error").count(), 1, "{got}");
    // Also when the call grows two parameters at once.
    let got = errors(
        "fn f[A, B](n: Int, a: A, b: B) -> Int => if n == 0 { 0 } else { f(n - 1, [a], (b, b)) }\n",
    );
    assert_eq!(got.matches("error:").count(), 1, "{got}");
    assert!(
        got.contains("`A` becomes `List[A]` and `B` becomes `(B, B)` here"),
        "{got}"
    );
    // Two calls that grow are two faults: mending one leaves the other.
    let got = errors(
        "fn f[T](n: Int, x: T) -> Int => if n == 0 { 0 } else { f(n - 1, [x]) + f(n - 1, Some(x)) }\n",
    );
    assert_eq!(got.matches("error:").count(), 2, "{got}");
}

/// SPEC 5.7: what a type needs is what a description of it needs. A
/// function type needs nothing, and an argument of a struct or enum is
/// needed only where the fields hold it.
#[test]
fn a_type_may_name_itself_where_no_description_follows() {
    let thunk = "struct Thunk[T] {\n  run: fn() -> T\n}\n\n";
    let tag = "struct Tag[T] {\n  id: Int\n}\n\n";
    accepts(&format!(
        "{thunk}struct Stream[T] {{\n  head: T\n  tail: Thunk[Stream[(T, T)]]\n}}\n"
    ));
    accepts("struct Lazy[T] {\n  value: T\n  next: fn() -> Lazy[List[T]]\n}\n");
    accepts(&format!(
        "{tag}struct Node[T] {{\n  value: T\n  tag: Tag[Node[List[T]]]\n}}\n"
    ));
    // Through a second type whose fields do not hold the argument either.
    accepts(&format!(
        "{tag}struct Mid[U] {{\n  t: Tag[U]\n}}\n\nstruct Node[T] {{\n  value: T\n  mid: Mid[Node[(T, T)]]\n}}\n"
    ));
    // A function that goes through such a type to any depth is still endless.
    rejects(
        &format!(
            "{thunk}struct Stream[T] {{\n  head: T\n  tail: Thunk[Stream[(T, T)]]\n}}\n\nfn walk[T](s: Stream[T], n: Int) -> Int => if n == 0 {{ 0 }} else {{ walk((s.tail.run)(), n - 1) }}\n"
        ),
        "`walk` calls itself with a type that grows every time",
    );
    // Where the fields hold the argument, the types inside it are needed.
    rejects(
        "struct Box[T] {\n  v: T\n}\n\nstruct Nest[T] {\n  next: Box[Nest[List[T]]]?\n}\n",
        "`Nest` contains itself with a type that grows every time",
    );
    rejects(
        "struct Box[T] {\n  v: List[(Int, T)]\n}\n\nstruct Nest[T] {\n  next: Box[Nest[List[T]]]?\n}\n",
        "`Nest` contains itself",
    );
    // An argument that no field holds still tells one instance of the type
    // from another, so a cycle through it grows without end.
    rejects(
        "enum E[T] {\n  End\n  More(List[F[T]])\n}\n\nstruct F[T] {\n  e: E[(T, Int)]\n}\n",
        "`F` and `E` contain each other",
    );
    rejects(
        "struct A[T] {\n  next: B[T]?\n}\n\nstruct B[T] {\n  back: A[List[T]]?\n}\n",
        "contain each other with a type that grows every time",
    );
    // A method has the type parameters of its type, then its own.
    rejects(
        "struct Box[T] {\n  v: T\n}\n\nfn Box[T].deeper(self, n: Int) -> Int {\n  if n == 0 { 0 } else { Box(v: self).deeper(n - 1) }\n}\n",
        "`Box[T].deeper` needs `Box[Box[T]].deeper`",
    );
}

/// The message about endless instances is of a size that can be read,
/// however long the way round and however fast the types grow on it. Eight
/// functions that each pass a tuple of twelve used to take all the memory
/// there was to write the note.
#[test]
fn the_message_about_endless_instances_stays_small() {
    let mut ring = String::new();
    for i in 0..8 {
        let next = (i + 1) % 8;
        ring += &format!(
            "fn f{i}[T](n: Int, x: T) -> Int => if n == 0 {{ 0 }} else {{ f{next}(n - 1, (x, x, x, x, x, x, x, x, x, x, x, x)) }}\n"
        );
    }
    let got = errors(&ring);
    assert_eq!(got.matches("error:").count(), 8, "{got}");
    assert!(
        got.contains("`f0`, `f1`, `f2` and 5 others call each other"),
        "{got}"
    );
    assert!(got.len() < 40_000, "{} bytes", got.len());

    // A long way round with small steps.
    let mut ring = String::new();
    for i in 0..300 {
        let next = (i + 1) % 300;
        ring += &format!("fn f{i}[T](n: Int, x: T) -> Int => f{next}(n, [[[[x]]]])\n");
    }
    let got = errors(&ring);
    assert_eq!(got.matches("error:").count(), 300, "{}", got.len());
    assert!(got.len() < 300 * 3_000, "{} bytes", got.len());
}

/// SPEC 16: finitely many instances can still be more than can be made.
#[test]
fn a_program_may_not_need_too_many_or_too_large_instances() {
    let chain = |steps: usize, used: bool| {
        let mut text = String::new();
        for i in 0..steps {
            text += &format!("fn d{i}[T](x: T) -> Int => d{}((x, x))\n", i + 1);
        }
        text += &format!("fn d{steps}[T](x: T) -> Int => 0\n");
        if used {
            text += "fn main() -> Int => d0(1)\n";
        }
        text
    };
    // Twelve doublings: a type of 8191 parts.
    accepts(&chain(12, true));
    rejects(
        &chain(13, true),
        "the type arguments of `d13` get too large here",
    );
    rejects(
        &chain(30, true),
        "the type arguments of `d13` get too large here",
    );
    // What nothing without type parameters uses has no instances at all.
    accepts(&chain(30, false));

    let bits = |k: usize| {
        let names: Vec<String> = (0..k).map(|i| format!("x{i}")).collect();
        let params: Vec<String> = (0..k).map(|i| format!("T{i}")).collect();
        let typed: Vec<String> = (0..k).map(|i| format!("x{i}: T{i}")).collect();
        let passed = names[..k - 1].join(", ");
        format!(
            "fn bits[{}](n: Int, {}) -> Int {{\n  if n == 0 {{\n    return 0\n  }}\n  bits(n - 1, 1, {passed}) + bits(n - 1, \"s\", {passed})\n}}\n\nfn main() -> Int => bits(2, {})\n",
            params.join(", "),
            typed.join(", "),
            vec!["true"; k].join(", ")
        )
    };
    // Two instances for every way to fill the parameters with Int or Str.
    accepts(&bits(10));
    rejects(
        &bits(17),
        "this program needs more than 100000 instances of generic functions and types",
    );
}

/// SPEC 16: a type has at most 10,000 parts, wherever it comes from; 10,000
/// are fine and 10,001 are an error.
#[test]
fn a_type_may_have_ten_thousand_parts() {
    // Written: a tuple is one part more than its elements.
    let written = |n: usize| format!("fn f(x: ({})) {{}}\n", vec!["Int"; n].join(", "));
    accepts(&written(9_999));
    let got = errors(&written(10_000));
    assert!(got.contains("error: this type is too large"), "{got}");
    assert!(
        got.contains("10001 parts, and a type may have 10000"),
        "{got}"
    );
    assert_eq!(got.matches("error:").count(), 1, "{got}");

    // Of an expression: `t` has 9998 parts, 8191 and 1806 and one.
    let around = |value: &str| {
        format!(
            "fn main() {{\n{}  let t = (a12, a9, a8, a7, a3, 1, 2)\n  let all = {value}\n}}\n",
            large::doubling(12)
        )
    };
    accepts(&around("Some([t])"));
    let got = errors(&around("Some(Some([t]))"));
    assert!(
        got.contains("error: the type of this expression is too large"),
        "{got}"
    );
    assert!(
        got.contains("10001 parts, and a type may have 10000"),
        "{got}"
    );
    assert!(
        got.contains("it is `A?`, where `A` stands for a type of 10000 parts"),
        "{got}"
    );

    // In an instance: `[x]` is a `List[T]`, one part more than `T` is.
    let instance = |value: &str| {
        format!(
            "fn one[T](x: T) -> Int {{\n  let xs = [x]\n  xs.len()\n}}\n\nfn main() -> Int {{\n{}  let t = (a12, a9, a8, a7, a3, 1, 2)\n  one({value})\n}}\n",
            large::doubling(12)
        )
    };
    accepts(&instance("[t]"));
    let got = errors(&instance("Some([t])"));
    assert!(
        got.contains("error: the type of this expression gets too large"),
        "{got}"
    );
    assert!(
        got.contains("10001 parts where `T` has 10000, and a type may have 10000"),
        "{got}"
    );
    assert!(
        got.contains("`main` needs `one[...]`, in which the type is this large"),
        "{got}"
    );

    // A type of the library is no place for an error about the program:
    // the map here is a type of 10,000 parts, and making it from its
    // entries takes a list of them, which is one more.
    let got = errors(&around("[1: t]"));
    assert!(
        got.contains("error: a type gets too large in the standard library\n  --> test.tarn:"),
        "{got}"
    );
    assert_eq!(got.matches("error:").count(), 1, "{got}");
    accepts(&around("[1: a12]"));
}

/// The known gap that SPEC 16 closes: a type that doubles at every step
/// took the checker's time and memory, doubling as well. Each program here
/// does it in another way, and each gets one short error at once.
#[test]
fn types_that_grow_at_every_step_are_refused_quickly() {
    for (name, text) in large::growing().into_iter().chain(large::wide()) {
        let start = std::time::Instant::now();
        let got = errors(&text);
        let taken = start.elapsed();
        assert_eq!(got.matches("error:").count(), 1, "{name}:\n{got}");
        // What is only expected is not the type of anything: the error
        // is that the argument is not of it, and the message stays short.
        if name != "a type that is only expected" {
            assert!(got.contains("too large"), "{name}:\n{got}");
            // `a type may have 10000`, or `more than 10000 parts` where
            // it is the type arguments of an instance.
            assert!(got.contains("10000"), "{name}:\n{got}");
        }
        assert!(got.len() < 2_500, "{name}: {} bytes\n{got}", got.len());
        // A twentieth of a second as it is, for the slowest of them.
        assert!(taken.as_secs() < 10, "{name}: {taken:?}");
    }

    // Two places are two errors, and what is made of them is none.
    let twice = format!(
        "fn main() {{\n{}  let b = (a13, a12)\n  let c = (a11, a12, a12)\n}}\n",
        large::doubling(13)
    );
    let got = errors(&twice);
    assert_eq!(got.matches("error:").count(), 2, "{got}");
    assert!(got.contains("let a13 = (a12, a12)"), "{got}");
    assert!(got.contains("let c = (a11, a12, a12)"), "{got}");

    // Unknowns that become known one after the other, each in many types:
    // every binding is one step for each type it is in, not a walk through
    // each of them.
    let mut text = String::from("fn main() {\n  let a0 = 0\n");
    for i in 1..=600 {
        text += &format!("  let a{i} = (None, a{})\n", i - 1);
    }
    for i in 1..=600 {
        text += &format!("  let b{i}: Int? = a{i}.0\n");
    }
    text += "}\n";
    let start = std::time::Instant::now();
    accepts(&text);
    // A second as it is; four with the walk.
    assert!(start.elapsed().as_secs() < 20, "{:?}", start.elapsed());
}

/// The rule about instances looks at every type of every expression. It
/// must not look at a type again for every level of its nesting: `check`
/// took minutes for a function with a thousand bindings like these.
#[test]
fn deeply_nested_types_are_checked_quickly() {
    let mut text = String::from("fn deep[T](x: T) -> Int {\n  let v0 = Some(x)\n");
    for i in 1..600 {
        text += &format!("  let v{i} = Some(v{})\n", i - 1);
    }
    text += "  0\n}\n\nfn main() -> Int => deep(1)\n";
    let start = std::time::Instant::now();
    accepts(&text);
    // Half a second as it is; eighteen with the fault.
    assert!(start.elapsed().as_secs() < 10, "{:?}", start.elapsed());

    let mut text = String::from("fn g0[T](x: T) -> Int => 0\n");
    for i in 1..6000usize {
        text += &format!(
            "fn g{i}[T](x: T) -> Int => g{}([x]) + g{}(Some(x))\n",
            i - 1,
            i.saturating_sub(7)
        );
    }
    let start = std::time::Instant::now();
    accepts(&text);
    assert!(start.elapsed().as_secs() < 10, "{:?}", start.elapsed());
}

#[test]
fn the_last_expression_is_dropped_where_nothing_is_expected() {
    // SPEC 7.12: a function without `->`, a loop body and an `if` without
    // `else` drop the value of their last expression.
    accepts("fn f(xs: List[Int]) {\n  xs.pop()\n}\n");
    accepts("fn f(xs: List[Int]) {\n  for x in xs {\n    xs.pop()\n  }\n}\n");
    accepts("fn f(xs: List[Int]) {\n  if xs.len() > 1 {\n    xs.pop()\n  }\n}\n");
    accepts("fn f(xs: List[Int]) {\n  xs.each(fn(x) {\n    xs.len()\n  })\n}\n");
    accepts(
        "fn f(xs: List[Int], b: Bool) {\n  match b {\n    true => xs.pop()\n    false => xs.first()\n  }\n}\n",
    );
    rejects(
        "fn f(xs: List[Int]) -> Int {\n  xs.pop()\n}\n",
        "expected `Int`, found `Int?`",
    );
}

#[test]
fn code_that_cannot_continue_fits_any_type() {
    accepts("fn f(x: Int?) -> Int {\n  let Some(n) = x else {\n    return 0\n  }\n  n\n}\n");
    accepts(
        "fn f(x: Int?) -> Int {\n  match x {\n    Some(n) => n\n    None => panic(\"none\")\n  }\n}\n",
    );
    accepts("fn f() -> Int {\n  while true {\n  }\n}\n");
    accepts(
        "fn f(xs: List[Int]) -> Int {\n  for x in xs {\n    let y = if x > 0 { x } else { continue }\n    return y\n  }\n  0\n}\n",
    );
    rejects(
        "fn f() -> Int {\n  while true {\n    break\n  }\n}\n",
        "its body ends without a value",
    );
}

#[test]
fn variants_are_found_through_the_expected_type() {
    let two = "enum Light {\n  On\n  Off\n}\n\nenum Switch {\n  On\n  Off\n}\n\n";
    accepts(&format!("{two}fn f() -> Light => On\n"));
    accepts(&format!(
        "{two}fn f(s: Switch) -> Bool {{\n  match s {{\n    On => true\n    Off => false\n  }}\n}}\n"
    ));
    accepts(&format!("{two}fn f() -> Bool => Light.On == Light.Off\n"));
    rejects(
        &format!("{two}fn f() {{\n  let x = On\n}}\n"),
        "is a variant of more than one enum",
    );
}

#[test]
fn a_struct_wins_over_a_variant_of_the_same_name() {
    // SPEC 3.3.
    accepts(
        "struct Circle {\n  r: Float\n}\n\nenum Shape {\n  Circle(Float)\n  Dot\n}\n\nfn f() -> Circle => Circle(r: 1.0)\n\nfn g() -> Shape => Shape.Circle(1.0)\n",
    );
}

#[test]
fn question_mark_passes_options_and_results_up() {
    accepts("fn f(s: Str) -> Int? {\n  let n = s.to_int()?\n  Some(n + 1)\n}\n");
    accepts(
        "fn f(fs: Fs) -> Result[Int, Str] {\n  let text = fs.read(\"a\")?\n  Ok(text.len())\n}\n",
    );
    accepts(
        "fn f(fs: Fs) -> Result[Int, Str] {\n  let n = fs.read(\"a\")?.trim().to_int().ok_or(\"not a number\")?\n  Ok(n)\n}\n",
    );
    accepts(
        "fn f(xs: List[Str]) -> List[Int]? {\n  let out = []\n  for x in xs {\n    out.push(x.to_int()?)\n  }\n  Some(out)\n}\n",
    );
}

#[test]
fn patterns_bind_names_of_the_right_types() {
    accepts("fn f(p: (Int, Str)) -> Str {\n  let (n, s) = p\n  s.repeat(n)\n}\n");
    accepts(
        "fn f(r: Result[Int?, Str]) -> Int {\n  match r {\n    Ok(Some(n)) if n > 0 => n\n    Ok(Some(_)) | Ok(None) => 0\n    Err(e) => e.len()\n  }\n}\n",
    );
    accepts(
        "fn f(m: Map[Str, Int]) -> Int {\n  var total = 0\n  for (k, v) in m {\n    total += k.len() + v\n  }\n  total\n}\n",
    );
    accepts(
        "fn f(x: Int?) -> Int {\n  if let Some(n) = x {\n    return n\n  }\n  var y = x\n  while let Some(n) = y {\n    y = None\n  }\n  0\n}\n",
    );
    accepts(
        "fn f(c: Int) -> Bool {\n  match c {\n    'a' | 'b' => true\n    -1 => false\n    _ => false\n  }\n}\n",
    );
}

#[test]
fn assignment_reaches_variables_fields_and_elements() {
    accepts(
        "struct P {\n  var x: Int\n}\n\nfn f(p: P, xs: List[Int], m: Map[Str, List[Int]]) {\n  var n = 0\n  n += 1\n  p.x = n\n  p.x *= 2\n  xs[0] = p.x\n  xs[0] -= 1\n  m[\"a\"] = xs\n  m[\"a\"][0] += 1\n}\n",
    );
}

#[test]
fn lambdas_capture_bindings_that_cannot_change() {
    accepts("fn f(n: Int) -> fn(Int) -> Int {\n  let k = n * 2\n  fn(x) => x + k + n\n}\n");
    accepts("fn f() -> fn() -> fn() -> Int {\n  let a = 1\n  fn() => fn() => a\n}\n");
    rejects(
        "fn f() -> fn() -> Int {\n  var a = 1\n  fn() => a\n}\n",
        "a lambda cannot use the `var` binding `a`",
    );
}

#[test]
fn constants_are_computed_when_the_program_is_checked() {
    accepts(
        "let kilo = 1024\nlet mega = kilo * kilo\nlet name = \"tarn\"\nlet ok = mega > kilo and not false\nlet half = 1.0 / 2.0\n\nfn f() -> Int => mega\n",
    );
    rejects("let big = 9223372036854775807 + 1\n", "integer overflow");
}

#[test]
fn methods_and_functions_of_a_type_are_told_apart() {
    let t = "struct Counter {\n  var n: Int\n}\n\nfn Counter.new() -> Counter => Counter(n: 0)\n\nfn Counter.bump(self) -> Int {\n  self.n += 1\n  self.n\n}\n\n";
    accepts(&format!("{t}fn f() -> Int => Counter.new().bump()\n"));
    rejects(
        &format!("{t}fn f() -> Int => Counter.bump()\n"),
        "is a method: it is called on a value",
    );
}

#[test]
fn every_value_can_be_compared_printed_and_used_as_a_key() {
    accepts(
        "struct P {\n  x: Int\n}\n\nfn f(a: P, b: P) -> Str {\n  let m = [a: 1]\n  if a == b or m.has(b) {\n    return \"{a}\"\n  }\n  str([a, b])\n}\n",
    );
}

/// SPEC 16: the limits are errors one past them, and fine at them.
#[test]
fn declarations_have_size_limits() {
    let fields = |n: usize| {
        let lines: Vec<String> = (0..n).map(|i| format!("  f{i}: Int")).collect();
        format!("struct Wide {{\n{}\n}}\n", lines.join("\n"))
    };
    accepts(&fields(255));
    rejects(&fields(256), "a struct can have at most 255 fields");

    let variants = |n: usize| {
        let lines: Vec<String> = (0..n).map(|i| format!("  V{i}")).collect();
        format!("enum Many {{\n{}\n}}\n", lines.join("\n"))
    };
    accepts(&variants(4096));
    rejects(&variants(4097), "an enum can have at most 4096 variants");

    let variant_fields =
        |n: usize| format!("enum One {{\n  V({})\n}}\n", vec!["Int"; n].join(", "));
    accepts(&variant_fields(255));
    rejects(
        &variant_fields(256),
        "a variant can have at most 255 fields",
    );

    let params = |n: usize| {
        let list: Vec<String> = (0..n).map(|i| format!("p{i}: Int")).collect();
        format!("fn wide({}) -> Int => p0\n", list.join(", "))
    };
    accepts(&params(255));
    rejects(&params(256), "a function can have at most 255 parameters");

    let lambda = |n: usize| {
        let list: Vec<String> = (0..n).map(|i| format!("p{i}: Int")).collect();
        format!("fn f() {{\n  let g = fn({}) => p0\n}}\n", list.join(", "))
    };
    accepts(&lambda(255));
    rejects(&lambda(256), "a function can have at most 255 parameters");
}
