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

/// The most memory that this process has had at one time, in MiB, where
/// the system tells (Linux).
fn peak_memory() -> Option<usize> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|l| l.starts_with("VmHWM:"))?;
    let kib = line.split_whitespace().nth(1)?.parse::<usize>().ok()?;
    Some(kib / 1024)
}

/// Runs `f`, which must not take a gigabyte more than the tests have had
/// so far: all of them together run in half of one, and each fault that
/// this is used against took two or more.
#[track_caller]
fn in_little_memory<T>(f: impl FnOnce() -> T) -> T {
    let before = peak_memory();
    let out = f();
    if let (Some(before), Some(after)) = (before, peak_memory()) {
        assert!(after - before < 1024, "{} MiB more", after - before);
    }
    out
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

/// SPEC 16: the type arguments of all instances together have at most
/// 2,000,000 parts. The limits on the number of instances and on the size
/// of one allow five hundred times as many, and counting them took the
/// memory of the machine: 4 GB for the first program here, of 547 bytes.
#[test]
fn the_type_arguments_of_all_instances_have_a_limit() {
    let message = "error: this program needs instances of generic functions and types whose type arguments have more than 2000000 parts together";
    let refused = |text: &str, used: &str| {
        let start = std::time::Instant::now();
        let got = errors(text);
        assert!(got.contains(message), "{got}");
        assert!(
            got.contains(&format!(
                "one more of `{used}` is needed here, with type arguments of "
            )),
            "{got}"
        );
        assert_eq!(got.matches("error:").count(), 1, "{got}");
        assert!(got.len() < 2_500, "{} bytes\n{got}", got.len());
        // A twentieth of a second as it is.
        assert!(start.elapsed().as_secs() < 10, "{:?}", start.elapsed());
    };

    // A function that passes its seven arguments on in every order: 5,040
    // instances, each with seven types of more than a thousand parts.
    let orders = |k: usize| {
        let upper: Vec<String> = (0..k).map(|i| format!("T{i}")).collect();
        let lower: Vec<String> = (0..k).map(|i| format!("x{i}")).collect();
        let typed: Vec<String> = (0..k).map(|i| format!("x{i}: T{i}")).collect();
        let mut swapped = lower.clone();
        swapped.swap(0, 1);
        let mut turned = lower.clone();
        turned.rotate_left(1);
        let given: Vec<String> = (0..k)
            .map(|i| format!("(a9{})", ", 1".repeat(i + 1)))
            .collect();
        format!(
            "fn p[{}](n: Int, {}) -> Int {{\n  if n == 0 {{\n    return 0\n  }}\n  p(n - 1, {}) + p(n - 1, {})\n}}\n\nfn main() -> Int {{\n{}  p(1, {})\n}}\n",
            upper.join(", "),
            typed.join(", "),
            swapped.join(", "),
            turned.join(", "),
            large::doubling(9),
            given.join(", ")
        )
    };
    accepts(&orders(4));
    in_little_memory(|| refused(&orders(7), "p"));
    refused(&orders(8), "p");

    // Two calls at each of seventeen levels, each with a type of its own
    // that has more than 8,191 parts: 131,071 instances, were they made.
    let mut tree = String::new();
    for i in 0..17 {
        tree += &format!(
            "fn f{i}[T](x: T) -> Int => f{0}((x, 1)) + f{0}((x, \"\"))\n",
            i + 1
        );
    }
    tree += &format!(
        "fn f17[T](x: T) -> Int => 0\n\nfn main() -> Int {{\n{}  f0(a12)\n}}\n",
        large::doubling(12)
    );
    refused(&tree, "f7");

    // Up to the limit and no further: 199 instances with a type of 10,000
    // parts, and one more with a type of `m`. What the standard library
    // needs for itself is counted too, so the most that `m` can be is a
    // little less than 10,000.
    let ints = |parts: usize| format!("({})", vec!["1"; parts - 1].join(", "));
    let with = |more: &str| {
        let mut text = String::new();
        for i in 0..198 {
            text += &format!("fn c{i}[T](x: T) -> Int => c{}(x)\n", i + 1);
        }
        text + &format!(
            "fn c198[T](x: T) -> Int => 0\n\nfn one[T](x: T) -> Int => 1\n\nfn two[T](x: T) -> Int => 2\n\nfn main() -> Int {{\n{}  let t = (a12, a9, a8, a7, a3, 1, 2)\n  c0([[t]]) + {more}\n}}\n",
            large::doubling(12)
        )
    };
    let fits = |more: &str| errors(&with(more)).is_empty();
    let (mut most, mut over) = (3, 10_000);
    assert!(fits(&format!("one({})", ints(most))));
    // Instances are counted in the order in which they are needed, level
    // by level: the one that is too much is the last of the chain.
    refused(&with(&format!("one({})", ints(over))), "c198");
    while most + 1 < over {
        let middle = (most + over) / 2;
        if fits(&format!("one({})", ints(middle))) {
            most = middle;
        } else {
            over = middle;
        }
    }
    assert!((9_000..10_000).contains(&most), "{most}");
    // The same instance twice is one instance, and two are their sum,
    // whether of one function or of two.
    let (half, rest) = (most / 2 - 1, most - (most / 2 - 1));
    accepts(&with(&format!(
        "one({0}) + one({0}) + one({0})",
        ints(most)
    )));
    for other in ["one", "two"] {
        accepts(&with(&format!(
            "one({}) + {other}({})",
            ints(half),
            ints(rest)
        )));
        refused(
            &with(&format!(
                "one({}) + {other}({})",
                ints(half),
                ints(rest + 1)
            )),
            "c198",
        );
    }

    // What the standard library needs for itself is counted first, so the
    // instance that is too much is one that the program needs, and the
    // error is in the program. Here the instances of the program are
    // needed at once, by `main`, by what it calls and by what that calls:
    // 199 with a type of 10,000 parts, and `one`. Those of the library are
    // needed four steps from where they begin, and were counted after
    // these: the one with which it was too much was then one of them,
    // named at a line of the library.
    let level = |name: &str, calls: &[String]| {
        format!("fn {name}[T](x: T) -> Int => {}\n", calls.join(" + "))
    };
    let mut tree = String::new();
    let mut top = Vec::new();
    for i in 0..14 {
        let leaves: Vec<String> = (0..if i < 2 { 14 } else { 13 })
            .map(|j| format!("h{i}_{j}"))
            .collect();
        for leaf in &leaves {
            tree += &level(leaf, &["0".to_string()]);
        }
        let calls: Vec<String> = leaves.iter().map(|leaf| format!("{leaf}(x)")).collect();
        tree += &level(&format!("g{i}"), &calls);
        top.push(format!("g{i}(x)"));
    }
    tree += &level("f", &top);
    // 1 + 14 + 2 * 14 + 12 * 13 instances with the type of `[[t]]`.
    let wide = |last: usize| {
        format!(
            "{tree}fn one[T](x: T) -> Int => 1\n\nfn main() -> Int {{\n{}  let t = (a12, a9, a8, a7, a3, 1, 2)\n  f([[t]]) + one({})\n}}\n",
            large::doubling(12),
            ints(last)
        )
    };
    accepts(&wide(most));
    for more in [1, 2, 10_000 - most] {
        let got = errors(&wide(most + more));
        assert!(got.contains(message), "{more}: {got}");
        // The last that is counted: the last of the third step, which
        // the last line of `tree` but one needs.
        assert!(
            got.contains(" --> test.tarn:198:"),
            "{more}: {}",
            &got[..got.len().min(2_000)]
        );
        assert!(
            got.contains("one more of `h13_12` is needed here, with type arguments of 10000 parts"),
            "{more}: {got}"
        );
        assert!(
            got.contains("note: `main` needs `f[...]`, and so on for 1 more step to this place\n"),
            "{more}: {got}"
        );
        assert!(!got.contains("<std"), "{more}: {got}");
        assert_eq!(got.matches("error:").count(), 1, "{more}: {got}");
    }
    // Where it is the standard library that needs one instance more, for
    // something of its own that the program uses, the error is where the
    // program uses that, and not at a line of the library: `copy` needs
    // `slice` for each of these 62 types, after `one`, `copy` and `len`
    // were counted for all of them.
    let mut through = format!(
        "fn one[T](x: T) -> Int => [x].copy().len()\n\nfn main() -> Int {{\n{}  var t = 0\n",
        large::doubling(12)
    );
    for i in 0..62 {
        through += &format!("  t += one((a12{}))\n", ", 1".repeat(i + 1));
    }
    through += "  t\n}\n";
    let got = errors(&through);
    assert!(got.contains(message), "{got}");
    assert!(
        got.contains(" --> test.tarn:1:27\n  |\n1 | fn one[T](x: T) -> Int => [x].copy().len()\n  |                           ^^^^^^^^^^ one more of `List.slice` is needed by the standard library for this, with type arguments of "),
        "{got}"
    );
    assert!(
        got.contains("note: `main` needs `one[...]`, and so on for 1 more step to the place in the standard library that needs it"),
        "{got}"
    );
    assert!(!got.contains("<std"), "{got}");
    assert_eq!(got.matches("error:").count(), 1, "{got}");

    // Many small ones are no more than they were: 65,536 instances of
    // fifteen parts, and with one parameter more, too many instances.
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
    accepts(&bits(15));
    rejects(
        &bits(17),
        "this program needs more than 100000 instances of generic functions and types",
    );
}

/// SPEC 16: a type that is too large is reported once, and what is made of
/// it or would have been known through it is not reported as well. Each of
/// these had more errors than one: that a type cannot be told, where it
/// could not be told because the one that was reported was given up.
#[test]
fn a_type_that_is_too_large_is_one_error() {
    let one = |name: &str, text: &str, message: &str| {
        let got = errors(text);
        assert!(got.contains(message), "{name}:\n{got}");
        assert_eq!(got.matches("error:").count(), 1, "{name}:\n{got}");
        assert!(!got.contains("cannot tell"), "{name}:\n{got}");
    };
    let main = |n: usize, body: &str| format!("fn main() {{\n{}{body}}}\n", large::doubling(n));
    // The type of `f` would be a function of two arguments of 8,191 parts.
    one(
        "a lambda whose parameter is a function",
        &main(
            12,
            "  let g = fn(f) => f(a12, a12)\n  let n = g(fn(a, b) => 0)\n",
        ),
        "error: a type gets too large here",
    );
    one(
        "a lambda that is called at once",
        &main(12, "  let n = (fn(f) => f(a12, a12))(fn(a, b) => 0)\n"),
        "too large",
    );
    let wide = |n: usize| format!("({})", vec!["1"; n].join(", "));
    one(
        "a field that is larger than what it is given",
        &format!(
            "struct D[T] {{\n  x: (T, T)\n}}\n\nfn main() {{\n  let u = {}\n  let d = D(x: (u, u))\n}}\n",
            wide(4_999)
        ),
        "error: the type of this expression is too large",
    );
    let written = format!("List[({})]", vec!["Int"; 9_999].join(", "));
    one(
        "a result type that is written",
        &format!("fn f() -> {written} => []\n\nfn main() {{}}\n"),
        "error: this type is too large",
    );
    one(
        "a result type that is written, and a return",
        &format!(
            "fn f(n: Int) -> {written} {{\n  if n > 0 {{\n    return []\n  }}\n  let xs = []\n  xs\n}}\n\nfn main() {{}}\n"
        ),
        "error: this type is too large",
    );
    one(
        "the type of a binding that is written",
        &format!("fn main() {{\n  let x: {written} = []\n}}\n"),
        "error: this type is too large",
    );
    // The elements of `xs` become known in a call, and are then too much
    // for the tuple: `None` in what is pushed stays unknown for that.
    one(
        "a list whose elements are known later",
        &main(
            10,
            &format!(
                "  let xs = []\n  let t = ({})\n  xs.push((None, a10, 2))\n",
                vec!["xs"; 40].join(", ")
            ),
        ),
        "error: the type of this expression is too large",
    );
    // An unknown that is a part of the type that is refused would have
    // been known through it, by what is done with the value later, or
    // not: it is not said either way.
    one(
        "a tuple with an empty list in it",
        &main(12, "  let x = (a12, a12, [])\n  x.2.push(1)\n"),
        "error: the type of this expression is too large",
    );
    one(
        "a tuple with a binding in it that is not known",
        &main(12, "  let e = []\n  let x = (a12, a12, e)\n"),
        "error: the type of this expression is too large",
    );
    one(
        "a lambda whose parameter is in its result",
        &main(12, "  let x = (a12, a12, fn(q) => q)\n"),
        "error: the type of this expression is too large",
    );
    one(
        "the result of a lambda that is too large with its argument",
        &main(
            12,
            "  let e = None\n  let f = fn(q) => (q, q, e)\n  let y = f(a12)\n",
        ),
        "error: the type of this expression is too large",
    );
    // A value whose type would have been known through a variable, a
    // parameter or a field that has no type, for the error in it.
    one(
        "an empty list given to a variable of a type that was refused",
        &main(12, "  var q = (a12, a12)\n  q = []\n"),
        "error: the type of this expression is too large",
    );
    one(
        "an empty list given to a parameter of a type that was refused",
        &format!("fn f(x: {written}) -> Int => 0\n\nfn main() {{\n  let n = f([])\n}}\n"),
        "error: this type is too large",
    );
    one(
        "an empty list given to a field of a type that was refused",
        &format!("struct S {{\n  x: {written}\n}}\n\nfn main() {{\n  let s = S(x: [])\n}}\n"),
        "error: this type is too large",
    );
    // Such an unknown is not given up, only not asked for: another type
    // that it is a part of is too large as it would have been, and has its
    // error, here and not after the first one is fixed.
    for more in ["", "  e.push(1)\n"] {
        let got = errors(&main(
            12,
            &format!("  let e = []\n  let x = (a12, a12, e)\n  let y = (a12, e, a12)\n{more}"),
        ));
        assert_eq!(
            got.matches("error: the type of this expression is too large")
                .count(),
            2,
            "{got}"
        );
        assert!(got.contains("let x = (a12, a12, e)\n") && got.contains("let y = (a12, e, a12)\n"));
        assert_eq!(got.matches("error:").count(), 2, "{got}");
    }
    // What is not known whatever the type that is too large turns out to
    // be is said, also where it is written inside the expression that has
    // the error: here the lambda, whose type would be `fn(T) -> T` for the
    // `T` of 8,191 parts that it returns. Fixing the one error must not
    // bring three others to light.
    let got = errors(&format!(
        "fn id2[T](f: fn(T) -> T) -> Int => 0\n\nfn main() {{\n{}  let n = id2(fn(i) {{\n    let m = [:]\n    let e = []\n    let o = None\n    a12\n  }})\n}}\n",
        large::doubling(12)
    ));
    for message in [
        "error: the type of this expression is too large",
        "error: cannot tell what type `m` has",
        "error: cannot tell what type `e` has",
        "error: cannot tell what type `o` has",
    ] {
        assert_eq!(got.matches(message).count(), 1, "{message}:\n{got}");
    }
    assert_eq!(got.matches("error:").count(), 4, "{got}");
    // The same in a tuple: the parameter of the lambda is a part of the
    // type that is refused, and the map inside it is a part of nothing.
    let got = errors(&main(
        12,
        "  let x = (a12, a12, fn(q) {\n    let m = [:]\n    q\n  })\n",
    ));
    assert_eq!(got.matches("error:").count(), 2, "{got}");
    assert!(
        got.contains("error: cannot tell what type `m` has"),
        "{got}"
    );
    assert!(!got.contains("`q`"), "{got}");
    // Errors that have nothing to do with the size of a type are what
    // they were, each of them.
    let got = errors(&main(
        13,
        "  let b = []\n  let c = nope(1)\n  let d: Nope = 1\n  let e = None\n",
    ));
    for message in [
        "error: the type of this expression is too large",
        "error: cannot tell what type `b` has",
        "error: cannot find `nope`",
        "error: cannot find type `Nope`",
        "error: cannot tell what type `e` has",
    ] {
        assert_eq!(got.matches(message).count(), 1, "{message}:\n{got}");
    }
    assert_eq!(got.matches("error:").count(), 5, "{got}");
}

/// A call whose result is too large was compared with the type that is
/// expected of it before either was measured, part by part and with a copy
/// of both at each: more than a minute for the call of `sink` here.
#[test]
fn a_result_that_is_too_large_is_not_compared_with_what_is_expected() {
    let types = vec!["T"; 9_000].join(", ");
    let text = format!(
        "struct B[T] {{\n  v: T\n}}\n\nfn B[T].all(self) -> ({types}) => panic(\"no\")\n\nfn sink[T](b: B[T], y: ({types})) -> Int => 0\n\nfn main() {{\n{}  let b = B(v: a12)\n  let n = sink(b, b.all())\n}}\n",
        large::doubling(12)
    );
    let start = std::time::Instant::now();
    let got = errors(&text);
    assert!(
        got.contains("error: the type of this expression is too large"),
        "{got}"
    );
    assert_eq!(got.matches("error:").count(), 1, "{got}");
    // A tenth of a second as it is.
    assert!(start.elapsed().as_secs() < 15, "{:?}", start.elapsed());
}

/// An unknown that is bound to another unknown had its list of the types
/// it is in copied to that one: 2 GB for the two hundred lines here, where
/// one list is in ten thousand types and its element is bound to ten
/// thousand unknowns. (What is kept for each is counted in the tests of
/// `check/infer`.)
#[test]
fn unknowns_that_are_bound_to_each_other_are_one_unknown() {
    let mut text = String::from("fn main() -> Int {\n  let xs = []\n");
    for i in 0..100 {
        text += &format!("  let h{i} = [{}]\n", vec!["(xs, 1)"; 100].join(", "));
    }
    for i in 0..100 {
        text += &format!("  let k{i} = [xs[0], {}]\n", vec!["[][0]"; 100].join(", "));
    }
    text += "  xs.push(1)\n  xs.len()\n}\n";
    in_little_memory(|| accepts(&text));
    // And what cannot be known is still said, once for each place.
    let got = errors(&text.replace("  xs.push(1)\n", ""));
    assert_eq!(
        got.matches("error: cannot tell what type `xs` has").count(),
        1,
        "{}",
        &got[..got.len().min(3000)]
    );
}

/// SPEC 16 on what is counted: the result of a function type is a part
/// also where it is not written, and a message that counts says so.
#[test]
fn the_parts_of_a_type_are_told_as_they_are_counted() {
    let text = format!(
        "fn main() {{\n{}  let t = (a12, a9, a8, a7, a3, 1, 2)\n  let u = [t]\n  let f = fn(x) {{\n    let y = [u, x]\n  }}\n}}\n",
        large::doubling(12)
    );
    let got = errors(&text);
    assert!(
        got.contains("10001 parts, and a type may have 10000"),
        "{got}"
    );
    assert!(
        got.contains("it is `fn(A) -> ()`, where `A` stands for a type of 9999 parts"),
        "{got}"
    );
    assert_eq!(got.matches("error:").count(), 1, "{got}");
    // Written, both are the same type of four parts.
    accepts("fn f(g: fn(Int, Str)) -> fn(Int, Str) -> () => g\n\nfn main() {}\n");
}

/// Whether a `match` covers every case is a hard question, and the method
/// doubles its work with every column it splits where it is unlucky. Three
/// things that are certain keep it from that in the cases here, which took
/// from seconds to hours: an arm of `_` leaves nothing to ask, and two
/// constructors that leave the same arms are asked about once.
#[test]
fn a_match_with_many_columns_is_checked_quickly() {
    const N: usize = 24;
    // For each `i`, two arms that differ in column `i` and are the same
    // in column `N + i`.
    let arms = |last: &[String]| {
        let mut text = format!(
            "fn f(t: ({})) -> Int {{\n  match t {{\n",
            vec!["Bool"; 2 * N].join(", ")
        );
        let mut count = 0;
        for i in 0..N {
            for b in ["true", "false"] {
                let mut cells = vec!["_"; 2 * N];
                cells[i] = b;
                cells[N + i] = "true";
                text += &format!("    ({}) => {count}\n", cells.join(", "));
                count += 1;
            }
        }
        for arm in last {
            text += &format!("    {arm} => {count}\n");
            count += 1;
        }
        text + "  }\n}\n\nfn main() {}\n"
    };
    let row = |first: &str, second: &str| {
        let mut cells = vec![first; N];
        cells.extend(vec![second; N]);
        format!("({})", cells.join(", "))
    };
    let start = std::time::Instant::now();
    // A last arm that takes everything.
    accepts(&arms(&["_".to_string()]));
    // No such arm, and nothing is missing.
    accepts(&arms(&[row("_", "false")]));
    // One value is missing, and it is named.
    let got = errors(&arms(&[]));
    assert!(
        got.contains("error: this `match` does not cover every case"),
        "{got}"
    );
    let missing = format!("`{}` is not matched", row("true", "false"));
    assert!(got.contains(&missing), "{got}");
    assert_eq!(got.matches("error:").count(), 1, "{got}");
    // An arm that is covered by the others together, and none that is.
    let got = errors(&arms(&[row("_", "true"), "_".to_string()]));
    assert!(
        got.contains("error: this arm can never be reached"),
        "{got}"
    );
    assert_eq!(got.matches("error:").count(), 1, "{got}");
    // A tenth of a second as it is, for all of them.
    assert!(start.elapsed().as_secs() < 20, "{:?}", start.elapsed());
}

/// The rule about instances looks for the types that need a description
/// in every type of a function, and kept a copy of each type it had seen
/// at every level: of a type that is nested ten thousand deep, fifty
/// million parts, and 3 GB for these 117 lines.
#[test]
fn a_type_that_is_nested_deep_is_looked_at_where_it_is() {
    let deep = |inner: &str| format!("{}{inner}{}", "List[".repeat(90), "]".repeat(90));
    let mut text = format!(
        "fn wrap[T](x: T) -> {} => {}x{}\n\nfn main() {{\n  let a0 = 1\n",
        deep("T"),
        "[".repeat(90),
        "]".repeat(90)
    );
    for i in 1..=111 {
        text += &format!("  let a{i} = wrap(a{})\n", i - 1);
    }
    text += "}\n";
    // A type this deep is not for the stack of a test, where it is gone
    // through after the checker is done with it.
    tarn::stack::with_deep_stack(|| {
        in_little_memory(|| accepts(&text));
        // `a111` has 9,991 parts, and one more step would be 10,081.
        let more = text.replace(
            "  let a111 = wrap(a110)\n",
            "  let a111 = wrap(wrap(a110))\n",
        );
        let got = errors(&more);
        assert!(
            got.contains("10081 parts, and a type may have 10000"),
            "{got}"
        );
        assert_eq!(got.matches("error:").count(), 1, "{got}");
    });
}

/// A message shows a type in a text of a length that has a bound, however
/// deep in the type the place is that the message is about (SPEC 16). The
/// way to the place was written level by level: 238,015 bytes for the
/// first of these at five times the depth, of which one line was 118,869.
#[test]
fn a_mismatch_deep_inside_a_type_is_a_short_message() {
    // Two types that are the same 1,980 levels down, and then are not.
    let deep = |inner: &str| format!("{}{inner}{}", "List[".repeat(90), "]".repeat(90));
    let mut text = format!(
        "fn wrap[T](x: T) -> {} => {}x{}\n\nfn main() {{\n  let a0 = 1\n  let b0 = \"\"\n",
        deep("T"),
        "[".repeat(90),
        "]".repeat(90)
    );
    // (22 steps and not 110: the types of all the bindings on the way
    // are a third of a gigabyte for 110, as before.)
    for i in 1..=22 {
        text += &format!("  let a{i} = wrap(a{0})\n  let b{i} = wrap(b{0})\n", i - 1);
    }
    // Pairs 300 deep: each level of the way has `...` for what is beside
    // it.
    let mut pairs = String::from(
        "fn step[T](x: T) -> (Int, T) => (1, x)\n\nfn main() {\n  let a0 = 1\n  let b0 = \"\"\n",
    );
    for i in 1..=300 {
        pairs += &format!("  let a{i} = step(a{0})\n  let b{i} = step(b{0})\n", i - 1);
    }
    let cases = [
        (
            format!("{text}  let same = a22 == b22\n}}\n"),
            "error: cannot compare `... List[List[List[",
            "List[Int]]]",
            "List[Str]]]",
            "note: that place is 1980 types deep, and the `...` at the start stands for the outer 1960 of them\n",
        ),
        (
            format!("{text}  var v = a22\n  v = b22\n}}\n"),
            "error: expected `... List[List[List[",
            "List[Int]]]",
            "List[Str]]]",
            "note: that place is 1980 types deep, and the `...` at the start stands for the outer 1960 of them\n",
        ),
        (
            format!("{pairs}  let same = a300 == b300\n}}\n"),
            "error: cannot compare `... (..., (..., (..., ",
            "(..., Int)))",
            "(..., Str)))",
            "note: that place is 300 types deep, and the `...` at the start stands for the outer 283 of them\n",
        ),
        (
            format!("{pairs}  var v = [a300]\n  v = [b300]\n}}\n"),
            "error: expected `... (..., (..., (..., ",
            "(..., Int)))",
            "(..., Str)))",
            "note: that place is 300 types deep, and the `...` at the start stands for the outer 283 of them\n",
        ),
    ];
    tarn::stack::with_deep_stack(move || {
        for (text, start, left, right, depth) in &cases {
            let got = errors(text);
            assert!(got.starts_with(start), "{}", &got[..got.len().min(3_000)]);
            assert_eq!(got.matches("error:").count(), 1);
            assert!(got.len() < 2_500, "{} bytes", got.len());
            let longest = got.lines().map(str::len).max().unwrap_or(0);
            assert!(longest < 800, "a line of {longest} bytes");
            // Both ends are there, and how deep they are.
            assert!(got.contains(left) && got.contains(right), "{got}");
            assert!(got.contains("note: the types are long: each is shown at the first place where they differ, with `...` for what is beside it\n"), "{got}");
            assert!(got.contains(depth), "{got}");
        }
        // A type that is not known deep inside is shown there as shortly.
        let got = errors(&format!(
            "fn step[T](x: T) -> (Int, Int, Int, T) => (1, 2, 3, x)\n\nfn main() {{\n  let x = {}[]{}\n}}\n",
            "step(".repeat(80),
            ")".repeat(80)
        ));
        assert!(
            got.starts_with("error: cannot tell what type `x` has"),
            "{got}"
        );
        assert_eq!(got.matches("error:").count(), 1, "{got}");
        assert!(got.len() < 1_000, "{} bytes", got.len());
        assert!(
            got.contains("this is a `... (..., (..., (..., ") && got.contains("(..., List[_])))"),
            "{got}"
        );
        assert!(got.contains("note: the type is long: it is shown at the first place that is not known, with `...` for what is beside it\nnote: that place is 81 types deep, and the `...` at the start stands for the outer 64 of them\n"), "{got}");
    });
}

/// What a message says of two long types is true of them (SPEC 16): two
/// that differ in how many types they have inside them are the same text
/// where they are cut, and the message has the numbers; and the place
/// that is shown is one where they cannot be the same, not one where one
/// of them is not known.
#[test]
fn long_types_are_told_apart_by_what_tells_them_apart() {
    let around = "note: the types are long: each is shown at the first place where they differ, with `...` for what is beside it\n";
    let ints = |n: usize, of: &str| vec![of; n].join(", ");
    // 300 against 301, at the top and one level down.
    let got = errors(&format!(
        "fn f(x: ({})) {{}}\n\nfn main() {{\n  f(({}))\n}}\n",
        ints(300, "Int"),
        ints(301, "1")
    ));
    assert!(
        got.contains(
            "note: the types differ in length: a tuple of 300 elements against one of 301\n"
        ),
        "{got}"
    );
    assert!(!got.contains(around), "{got}");
    let got = errors(&format!(
        "fn f(x: (Str, ({}))) {{}}\n\nfn main() {{\n  f((\"\", ({})))\n}}\n",
        ints(300, "Int"),
        ints(301, "1")
    ));
    assert!(got.contains("error: expected `(..., (Int, Int, "), "{got}");
    assert!(
        got.contains(&format!("{around}note: at that place they differ in length: a tuple of 300 elements against one of 301\n")),
        "{got}"
    );
    // The parameters of a function type, too.
    let got = errors(&format!(
        "fn f(g: List[fn({}) -> Int]) {{}}\n\nfn main() {{\n  let g: List[fn({}) -> Int] = []\n  f(g)\n}}\n",
        ints(300, "Int"),
        ints(301, "Int")
    ));
    assert!(
        got.contains(&format!("{around}note: at that place they differ in length: a function of 300 parameters against one of 301\n")),
        "{got}"
    );
    assert_eq!(got.matches("error:").count(), 1, "{got}");

    // `(T, T)` against a long type and an `Int`: the first is not where
    // they differ, since `T` can be anything there. It cannot be an `Int`
    // after that.
    let got = errors(&format!(
        "struct D[T] {{\n  x: (T, T)\n}}\n\nfn main() {{\n{}  let d = D(x: (a12, 1))\n}}\n",
        large::doubling(12)
    ));
    assert!(
        got.starts_with("error: expected `(..., ((((((((((((Int, Int), (Int, Int)), "),
        "{got}"
    );
    assert!(got.contains("...)`, found `(..., Int)`\n"), "{got}");
    assert!(got.contains("^ this is `(..., Int)`\n"), "{got}");
    assert!(got.contains(around), "{got}");
    // A text is not cut inside a name.
    for cut in ["I...", "In...", "Bo...", "Boo...", "S...", "St..."] {
        assert!(!got.contains(cut), "{cut}: {got}");
    }
    let long = "Averyveryverylongnamethatgoesonandonandonforalongwhile";
    let got = errors(&format!(
        "struct {long} {{\n  a: Int\n}}\n\nfn f(x: ({})) {{}}\n\nfn main() {{\n  f(1)\n}}\n",
        ints(40, long)
    ));
    let shown = format!(
        "error: expected `({}...`, found `Int`",
        format!("{long}, ").repeat(4)
    );
    assert!(got.starts_with(&shown), "{got}");
}

/// A note that lists the parameters of a function has a bound as a whole,
/// and a type that was given up is written `_` in it, as one that is not
/// known: the mark of a type that had its error is one that nothing
/// explains.
#[test]
fn the_note_about_parameters_is_short() {
    // Forty parameters of 190 numbers each: 38,000 characters, written out.
    let big = format!("({})", vec!["Int"; 190].join(", "));
    let params: Vec<String> = (0..40).map(|i| format!("p{i}: {big}")).collect();
    let got = errors(&format!(
        "fn f({}) {{}}\n\nfn main() {{\n  f(1)\n}}\n",
        params.join(", ")
    ));
    assert!(
        got.contains("error: `f` takes 40 arguments, but 1 was given"),
        "{got}"
    );
    let note = got
        .lines()
        .find(|l| l.starts_with("note: the parameters are: "))
        .expect("the note");
    assert!(note.len() < 1_100, "{} bytes", note.len());
    assert!(
        note.starts_with("note: the parameters are: (Int, Int, Int, ")
            && note.ends_with(", and 25 more"),
        "{note}"
    );
    assert!(got.len() < 4_000, "{} bytes", got.len());
    // A few short ones are written as they were.
    let got = errors("fn f(a: Int, b: List[Str]) {}\n\nfn main() {\n  f(1)\n}\n");
    assert!(
        got.contains("note: the parameters are: Int, List[Str]\n"),
        "{got}"
    );
    // The type argument of the inner `pair` was given up with the type
    // that is too large.
    let got = errors(
        "fn pair[T](x: T) -> (T, T) => (x, x)\n\nfn main() {\n  let all = pair(pair(pair(pair(pair(pair(pair(pair(pair(pair(pair(pair(pair(pair(2, pair(pair(1)), 3))))))))))))))\n}\n",
    );
    assert!(
        got.contains("error: `pair` takes 1 argument, but 3 were given"),
        "{got}"
    );
    assert!(got.contains("note: the parameters are: _\n"), "{got}");
}

/// The checker does not go twice into the constructors of a column that
/// leave the same arms (`check/exhaust.rs`). Arms are the same only if
/// every literal in them is, and only for columns of the same types: each
/// of these is judged wrongly by a comparison that leaves one of that out.
/// (The random matches of the suite `fuzz` look for the same.)
#[test]
fn constructors_that_leave_other_arms_are_each_gone_into() {
    let uncovered = |text: &str, missing: &str| {
        let got = errors(text);
        assert!(
            got.contains("error: this `match` does not cover every case"),
            "{got}"
        );
        assert!(
            got.contains(&format!("`{missing}` is not matched")),
            "{got}"
        );
        assert_eq!(got.matches("error:").count(), 1, "{got}");
    };
    // The arms left under `L` and under `M` are written the same, and the
    // column that follows has no values under `L` and two under `M`.
    uncovered(
        "enum Void {}\n\nenum H[X, Y] {\n  L(X)\n  M(Y)\n}\n\nfn f(t: (H[Void, Bool], Bool)) -> Int {\n  match t {\n    (L(_), true) => 0\n    (M(_), true) => 1\n  }\n}\n\nfn main(w: World) {\n  w.out.print(\"{f((M(true), false))}\")\n}\n",
        "(M(true), false)",
    );
    // Under `true` and under `false` the arms differ in their truth
    // values only.
    uncovered(
        "fn f(t: (Bool, Bool, Bool)) -> Int {\n  match t {\n    (true, true, true) => 0\n    (true, true, false) => 1\n    (true, false, _) => 2\n    (false, true, true) => 3\n    (false, false, false) => 4\n    (false, true, _) => 5\n  }\n}\n\nfn main() {}\n",
        "(false, false, true)",
    );
    // The third arm is reached with `(false, 1)`, and with `(false, "a")`.
    accepts(
        "fn f(t: (Bool, Int)) -> Int {\n  match t {\n    (true, 1) => 0\n    (false, 2) => 1\n    (_, 1) => 2\n    _ => 3\n  }\n}\n\nfn main() {}\n",
    );
    accepts(
        "fn f(t: (Bool, Str)) -> Int {\n  match t {\n    (true, \"a\") => 0\n    (false, \"b\") => 1\n    (_, \"a\") => 2\n    _ => 3\n  }\n}\n\nfn main() {}\n",
    );
    // And it is not reached where the arms before it take all of it.
    rejects(
        "fn f(t: (Bool, Int)) -> Int {\n  match t {\n    (true, 1) => 0\n    (false, 1) => 1\n    (_, 1) => 2\n    _ => 3\n  }\n}\n\nfn main() {}\n",
        "error: this arm can never be reached",
    );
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
