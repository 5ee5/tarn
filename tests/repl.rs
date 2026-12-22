//! The interactive session, driven through the binary with its input on a
//! pipe (so without prompts).

use std::io::Write;
use std::process::{Command, Stdio};

/// Runs a session and returns what it wrote to standard output and to
/// standard error.
fn session(input: &str) -> (String, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_tarn"))
        .arg("repl")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start tarn");
    child
        .stdin
        .take()
        .expect("a pipe")
        .write_all(input.as_bytes())
        .expect("write the input");
    let output = child.wait_with_output().expect("wait for tarn");
    assert_eq!(output.status.code(), Some(0), "the session ended badly");
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

/// A session without errors: its whole output.
fn output(input: &str) -> String {
    let (out, err) = session(input);
    assert_eq!(err, "", "unexpected errors; output was:\n{out}");
    out
}

#[test]
fn expressions_print_their_value() {
    let out = output(
        "1 + 2\n\"text\"\n[1, 2].map(fn(x) => x * 2)\n(1, \"a\")\n2.5 * 2.0\nSome(\"x\")\n1 < 2\n",
    );
    assert_eq!(
        out,
        "3\n\"text\"\n[2, 4]\n(1, \"a\")\n5.0\nSome(\"x\")\ntrue\n"
    );
}

#[test]
fn unit_values_and_statements_print_nothing() {
    let out = output(
        "let x = 1\nvar y = 2\ny += x\n()\nlet xs = [1]\nxs.push(2)\nfor i in 0..2 {\n  xs.push(i)\n}\nxs\n",
    );
    assert_eq!(out, "[1, 2, 0, 1]\n");
}

#[test]
fn variables_last_and_can_change() {
    let out = output(
        "let x = 10\nvar n = 1\nn += x\nn *= 2\nn\nlet x = \"now a string\"\nx\nlet (a, b) = (1, 2)\na + b\n",
    );
    assert_eq!(out, "22\n\"now a string\"\n3\n");
}

#[test]
fn the_world_is_a_variable() {
    let out = output(
        "w.out.print(\"hello\")\nw.out.write(\"no newline\")\nw.args\nw.env.get(\"TARN_SURELY_NOT_SET\")\n",
    );
    assert_eq!(out, "hello\nno newline[]\nNone\n");
}

#[test]
fn declarations_are_kept() {
    let input = "\
fn twice(n: Int) -> Int => n * 2
struct Point {
  x: Int
  y: Int
}
fn Point.sum(self) -> Int => self.x + self.y
enum Shape {
  Dot
  Circle(Float)
}
let p = Point(x: 1, y: twice(4))
p
p.sum()
[Dot, Circle(1.5)]
";
    assert_eq!(output(input), "Point(x: 1, y: 8)\n9\n[Dot, Circle(1.5)]\n");
}

#[test]
fn a_function_can_be_declared_again() {
    let input = "\
fn f() -> Int => 1
let old = f
fn g() -> Int => f() + 10
g()
fn f() -> Int => 2
g()
f()
old()
old == f
";
    // `g` now calls the new `f`; a value made from the old one still is the old one.
    assert_eq!(output(input), "11\n12\n2\n1\nfalse\n");
}

#[test]
fn closures_and_objects_survive_between_steps() {
    let input = "\
let counter = [0]
let bump = fn() {
  counter[0] += 1
  counter[0]
}
bump()
bump()
counter
let m = [\"a\": 1]
m[\"b\"] = 2
m
same(m, m)
let add = fn(a: Int) => fn(b: Int) => a + b
let add5 = add(5)
add5(1)
add5 == add5
";
    assert_eq!(
        output(input),
        "1\n2\n[2]\n[\"a\": 1, \"b\": 2]\ntrue\n6\ntrue\n"
    );
}

#[test]
fn a_type_declared_again_forgets_its_variables() {
    let input = "\
enum Color { Red, Green }
let c = Green
let n = 1
enum Color { Red, Green, Blue }
n
Blue
c
";
    let (out, err) = session(input);
    assert_eq!(out, "1\nBlue\n");
    assert!(
        err.starts_with("note: `c` is forgotten: its type `Color` was declared again\n"),
        "{err}"
    );
    assert!(err.contains("cannot find `c`"), "{err}");
}

#[test]
fn errors_leave_the_session_as_it_was() {
    let input = "\
let x = 1
let y = x + \"one\"
y
x
fn broken() -> Int => \"no\"
broken()
x + 1
";
    let (out, err) = session(input);
    assert_eq!(out, "1\n2\n");
    assert_eq!(err.matches("error: ").count(), 4, "{err}");
    assert!(
        err.contains("cannot find `y`") && err.contains("cannot find `broken`"),
        "{err}"
    );
    // The message shows the line as it was typed.
    assert!(err.contains("| let y = x + \"one\"\n"), "{err}");
}

#[test]
fn a_declaration_that_breaks_an_old_one_is_refused() {
    let input = "\
struct P { x: Int }
fn get(p: P) -> Int => p.x
struct P { y: Int }
get(P(x: 3))
";
    let (out, err) = session(input);
    assert_eq!(out, "3\n");
    assert!(err.contains("has no field `x`"), "{err}");
}

#[test]
fn runtime_errors_do_not_end_the_session() {
    let input = "\
let xs = [1, 2]
var total = 0
total += xs[5]
let never = xs[9]
total
never
xs.push(3)
xs
panic(\"stop\")
w.out.print(\"still here\")
";
    let (out, err) = session(input);
    assert_eq!(out, "0\n[1, 2, 3]\nstill here\n");
    assert!(
        err.contains(
            "runtime error: index 5 is out of bounds for a list of length 2\n  at <repl>:"
        ),
        "{err}"
    );
    assert!(
        err.contains("runtime error: index 9 is out of bounds"),
        "{err}"
    );
    assert!(err.contains("cannot find `never`"), "{err}");
    assert!(err.contains("runtime error: stop\n"), "{err}");
}

#[test]
fn an_input_continues_while_it_is_unfinished() {
    let input = "\
let total = 1 +
  2 +
  3
total
let xs = [
  1,
  2,
]
xs.len()
fn long(a: Int,
        b: Int) -> Int {
  a + b
}
long(
  1,
  2,
)
if total > 5 {
  \"big\"
} else {
  \"small\"
}
";
    assert_eq!(output(input), "6\n2\n3\n\"big\"\n");
}

#[test]
fn an_empty_line_ends_an_unfinished_input() {
    let (out, err) = session("1 +\n\n2\n");
    assert_eq!(out, "2\n");
    assert!(err.contains("expected an expression after `+`"), "{err}");
}

#[test]
fn several_things_on_several_lines_are_one_input() {
    // Sent as one piece because the function body keeps the input open.
    let input =
        "fn area(w: Int, h: Int) -> Int {\n  let a = w * h\n  a\n}\nlet r = area(3, 4)\nr\n";
    assert_eq!(output(input), "12\n");
}

#[test]
fn commands() {
    let input = "\
let x = 1
var name = \"n\"
:vars
:type x + 1
:type [name]
:type fn(a: Int) => a > x
:type name.missing()
:type
:nonsense
:reset
x
:vars
:quit
1 + 1
";
    let (out, err) = session(input);
    assert_eq!(
        out,
        "let w: World\nlet x: Int\nvar name: Str\nInt\nList[Str]\nfn(Int) -> Bool\nlet w: World\n"
    );
    assert!(err.contains("has no method `missing`"), "{err}");
    assert!(err.contains("usage: :type EXPRESSION\n"), "{err}");
    assert!(
        err.contains("unknown command `:nonsense`; try :help\n"),
        "{err}"
    );
    assert!(err.contains("cannot find `x`"), "{err}");
    let (help, err) = session(":help\n");
    assert!(
        help.contains(":type EXPR") && help.contains(":quit"),
        "{help}"
    );
    assert_eq!(err, "");
}

#[test]
fn type_only_does_not_run_or_declare() {
    let input =
        ":type w.out.print(\"not printed\")\n:type [1].pop()\nlet xs = [1]\n:type xs.pop()\nxs\n";
    assert_eq!(output(input), "()\nInt?\nInt?\n[1]\n");
}

#[test]
fn the_program_shares_standard_input_with_the_session() {
    let input = "let line = w.input.read_line()\nthis line is data\nline\n1 + 1\n";
    assert_eq!(output(input), "Some(\"this line is data\")\n2\n");
}

#[test]
fn a_value_whose_type_cannot_be_told_is_reported_plainly() {
    let (out, err) = session("None\n[]\nlet e: List[Int] = []\ne\n");
    assert_eq!(out, "[]\n");
    assert_eq!(err.matches("error: ").count(), 2, "{err}");
    assert!(
        !err.contains("__"),
        "the session's own names leak into a message:\n{err}"
    );
}

#[test]
fn early_return_leaves_the_variables_alone() {
    let input = "let x = 1\nlet Some(y) = [0].get(5) else { return }\nx\n";
    let (out, err) = session(input);
    assert_eq!(out, "1\n");
    assert_eq!(err, "");
}

#[test]
fn tests_and_main_may_be_declared() {
    let input = "fn main(w: World) {\n  w.out.print(\"main\")\n}\nmain(w)\n";
    assert_eq!(output(input), "main\n");
}

#[test]
fn modules_can_be_imported() {
    let input = "use tests.run.errors.lib.math\nmath.mean([2, 4, 9])\nuse tests.run.errors.lib.math\nmath.mean([1])\n";
    assert_eq!(output(input), "5\n1\n");
}

#[test]
fn a_long_session_stays_correct() {
    let mut input = String::from("var total = 0\nlet fs: List[fn() -> Int] = []\n");
    for i in 0..60 {
        input += &format!("fn f{i}() -> Int => {i}\ntotal += f{i}()\nfs.push(f{i})\n");
    }
    input += "total\nfs.fold(0, fn(a, f) => a + f())\nfs.len()\n";
    assert_eq!(output(&input), "1770\n1770\n60\n");
}

#[test]
fn a_raw_string_may_run_over_several_lines() {
    let out = output("let text = `first\n  second`\ntext.lines()\n`one` + `\\n`\n");
    assert_eq!(out, "[\"first\", \"  second\"]\n\"one\\\\n\"\n");
}
