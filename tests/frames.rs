//! Functions whose frame is larger than what the stack check leaves free.
//!
//! Compiled code compares its stack pointer with a limit before a call, and
//! the runtime keeps 256 KiB free below that limit for the frame of the
//! function that is called and for its own functions. A function with a
//! larger frame is entered through a check of its own
//! (`Gen::enter_checked` in `src/native/mod.rs`); without it such a function
//! writes below the end of the stack, into nothing or into the heap.
//!
//! The programs are written here, not kept as files: each has a function
//! with a string of 40,000 pieces behind a condition that never holds. The
//! pieces of a string are handed to the runtime in the frame, so the
//! function has a frame of 320 KB however little of it a call uses. What a
//! call does use is the low end of it (the pieces of a short string) and
//! the runtime below that. Where another function does the calling, it has
//! a string of 7,000 pieces: a frame of 56 KB, as large as a frame may be
//! without a check of its own, and few enough of them to fill the stack
//! that the test is not a long one.
//!
//! Every program runs three times: with the interpreter, as machine code,
//! and as machine code with `TARN_LEAKS=1`. A function that calls itself
//! without end must stop with `stack overflow` at the same call on all
//! three, and one that stops by itself must give the same output and leave
//! no object behind.

use std::path::PathBuf;
use std::process::{Command, Stdio};

use tarn::check;
use tarn::diag;
use tarn::native::{self, Frames, Mode, Target};
use tarn::source::SourceMap;

/// The pieces of the long string: eight bytes of the frame each.
const PIECES: usize = 40_000;

/// What the runtime keeps free below the stack limit (`MARGIN` in
/// `runtime/src/start.rs`).
const MARGIN: u32 = 256 << 10;

/// The pieces of a string in a function that is to have a large frame, but
/// not one that is checked where the function is entered (64 KiB,
/// `LARGEST_FRAME` in `src/native/mod.rs`).
const FEWER: usize = 7_000;

/// Puts the long string where a program says `LONG`, and the one of
/// `FEWER` pieces where it says `SOME`. They are made of a local `s`.
fn program(text: &str) -> String {
    let string = |pieces: usize| format!("\"{}\"", "{s}".repeat(pieces));
    assert!(text.contains("LONG"));
    text.replace("LONG", &string(PIECES))
        .replace("SOME", &string(FEWER))
}

struct Outcome {
    out: String,
    err: String,
    code: i32,
}

fn directory(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("frames-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create a directory");
    dir
}

/// Runs `tarn` in `dir`, so that positions name the file alone.
fn tarn(dir: &PathBuf, args: &[&str], leaks: bool) -> Outcome {
    let mut command = Command::new(env!("CARGO_BIN_EXE_tarn"));
    if leaks {
        command.env("TARN_LEAKS", "1");
    } else {
        command.env_remove("TARN_LEAKS");
    }
    let output = command
        .current_dir(dir)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .expect("run tarn");
    Outcome {
        out: String::from_utf8_lossy(&output.stdout).into_owned(),
        err: String::from_utf8_lossy(&output.stderr).into_owned(),
        // -1: ended by a signal.
        code: output.status.code().unwrap_or(-1),
    }
}

/// The frames of a program, as the compiler measures them. The program
/// must have a frame that the margin does not hold, or it tests nothing.
fn frames(name: &str, text: &str, mode: Mode) -> Frames {
    let frames = tarn::stack::with_deep_stack(|| {
        let mut map = SourceMap::new();
        let checked = check::check(&mut map, "program.tarn", text, &|_| None);
        let errors: Vec<_> = checked
            .diags
            .iter()
            .filter(|d| d.is_error())
            .cloned()
            .collect();
        assert!(
            errors.is_empty(),
            "{name}: the program has errors:\n{}",
            diag::render_all(&errors, &map, false)
        );
        let (_, frames) = native::compile_and_measure(
            &checked.program,
            &map,
            checked.root_file,
            mode,
            &Target::Linux,
        )
        .unwrap_or_else(|e| panic!("{name}: {e}"));
        frames
    });
    println!(
        "{name}: the largest frame is {} bytes, {} more than the margin; {} deep",
        frames.largest,
        i64::from(frames.largest) - i64::from(MARGIN),
        frames.deep
    );
    assert!(
        frames.largest > MARGIN,
        "{name}: the largest frame is {} bytes, which the margin of {MARGIN} holds",
        frames.largest
    );
    frames
}

/// Where `needle` begins in the program, as a runtime error says it.
fn position(text: &str, needle: &str) -> String {
    let mut found = text.match_indices(needle);
    let (at, _) = found.next().expect("the text is in the program");
    assert!(found.next().is_none(), "`{needle}` is there twice");
    let line = text[..at].matches('\n').count() + 1;
    let column = at - text[..at].rfind('\n').map_or(0, |n| n + 1) + 1;
    format!("program.tarn:{line}:{column}")
}

/// A program that uses its stack up, and the call it must be stopped at.
fn overflows(name: &str, text: &str, deep: usize, call: &str) {
    let text = program(text);
    let measured = frames(name, &text, Mode::Program);
    assert_eq!(measured.deep, deep, "{name}: functions that check");
    let dir = directory(name);
    std::fs::write(dir.join("program.tarn"), &text).expect("write the program");
    let expected = format!(
        "runtime error: stack overflow\n  at {}\n",
        position(&text, call)
    );
    for (which, args, leaks) in [
        ("the interpreter", &["run", "program.tarn"][..], false),
        ("machine code", &["run", "--native", "program.tarn"], false),
        (
            "machine code with TARN_LEAKS",
            &["run", "--native", "program.tarn"],
            true,
        ),
    ] {
        let got = tarn(&dir, args, leaks);
        assert_eq!(got.err, expected, "{name}, {which}: standard error");
        assert_eq!(got.out, "start\n", "{name}, {which}: standard output");
        assert_eq!(got.code, 101, "{name}, {which}: exit status");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_function_that_calls_itself() {
    overflows(
        "itself",
        r#"fn big(n: Int, s: Str) -> Int {
  if n < 0 {
    return LONG.len()
  }
  let t = "{s}{n}{s}"
  t.len() + big(n + 1, s)
}

fn main(w: World) {
  w.out.print("start")
  w.out.print("{big(0, "ab")}")
}
"#,
        1,
        "big(n + 1, s)",
    );
}

/// The function with the frame makes no call: the check is the one of
/// the function that calls it by name, which was compiled first and is
/// compiled again when the frame is known.
#[test]
fn a_function_called_by_name() {
    overflows(
        "by-name",
        r#"fn leaf(n: Int, s: Str) -> Int {
  if n < 0 {
    return LONG.len()
  }
  let t = "{s}{n}{s}"
  t.len()
}

fn down(n: Int, s: Str) -> Int {
  if n < 0 {
    return SOME.len()
  }
  leaf(n, s) + down(n + 1, s)
}

fn main(w: World) {
  w.out.print("start")
  w.out.print("{down(0, "ab")}")
}
"#,
        1,
        "leaf(n, s)",
    );
}

#[test]
fn a_lambda() {
    overflows(
        "lambda",
        r#"fn down(n: Int, f: fn(Int) -> Int) -> Int {
  let s = "ab"
  if n < 0 {
    return SOME.len()
  }
  f(n) + down(n + 1, f)
}

fn main(w: World) {
  w.out.print("start")
  let s = "ab"
  let f = fn(n: Int) {
    if n < 0 {
      LONG.len()
    } else {
      let t = "{s}{n}{s}"
      t.len()
    }
  }
  w.out.print("{down(0, f)}")
}
"#,
        1,
        "f(n)",
    );
}

/// The function inside the value calls the function with the frame, and
/// neither knows where the call of the value is: it was noted there.
#[test]
fn a_function_as_a_value() {
    overflows(
        "value",
        r#"fn leaf(n: Int) -> Int {
  let s = "ab"
  if n < 0 {
    return LONG.len()
  }
  let t = "{s}{n}{s}"
  t.len()
}

fn down(n: Int, f: fn(Int) -> Int) -> Int {
  let s = "ab"
  if n < 0 {
    return SOME.len()
  }
  f(n) + down(n + 1, f)
}

fn main(w: World) {
  w.out.print("start")
  w.out.print("{down(0, leaf)}")
}
"#,
        1,
        "f(n)",
    );
}

/// The same four, forty calls deep and no deeper, and a `main` with such
/// a frame: they run.
#[test]
fn large_frames_run() {
    let text = program(
        r#"fn big(n: Int, s: Str) -> Int {
  if n < 0 {
    return LONG.len()
  }
  if n == 40 {
    return 0
  }
  let t = "{s}{n}{s}"
  t.len() + big(n + 1, s)
}

fn leaf(n: Int) -> Int {
  let s = "leaf"
  if n < 0 {
    return LONG.len()
  }
  let t = "{s}{n}{s}"
  t.len()
}

fn by_name(n: Int) -> Int {
  if n == 40 {
    return 0
  }
  leaf(n) + by_name(n + 1)
}

fn by_value(n: Int, f: fn(Int) -> Int) -> Int {
  if n == 40 {
    return 0
  }
  f(n) + by_value(n + 1, f)
}

fn main(w: World) {
  let s = "ab"
  if w.args.len() > 100 {
    w.out.print(LONG)
  }
  let lambda = fn(n: Int) {
    if n < 0 {
      LONG.len()
    } else {
      let t = "{s}{n}{s}"
      t.len()
    }
  }
  w.out.print("itself: {big(0, s)}")
  w.out.print("by name: {by_name(0)}")
  w.out.print("a lambda: {by_value(0, lambda)}")
  w.out.print("a function as a value: {by_value(0, leaf)}")
}
"#,
    );
    let measured = frames("run", &text, Mode::Program);
    assert_eq!(measured.deep, 4, "functions that check");
    // The numbers 0 to 39 are 70 digits; around each stands `ab` or
    // `leaf`, twice.
    let expected = format!(
        "itself: {}\nby name: {}\na lambda: {}\na function as a value: {}\n",
        40 * 4 + 70,
        40 * 8 + 70,
        40 * 4 + 70,
        40 * 8 + 70
    );
    let dir = directory("run");
    std::fs::write(dir.join("program.tarn"), &text).expect("write the program");
    for (which, args, leaks) in [
        ("the interpreter", &["run", "program.tarn"][..], false),
        ("machine code", &["run", "--native", "program.tarn"], false),
        (
            "machine code with TARN_LEAKS",
            &["run", "--native", "program.tarn"],
            true,
        ),
    ] {
        let got = tarn(&dir, args, leaks);
        let report = if leaks {
            "TARN_LEAKS: 0 objects alive at exit\n"
        } else {
            ""
        };
        assert_eq!(got.err, report, "{which}: standard error");
        assert_eq!(got.out, expected, "{which}: standard output");
        assert_eq!(got.code, 0, "{which}: exit status");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A test is called by the runtime, through the same check.
#[test]
fn a_test_with_a_large_frame() {
    let text = program(
        r#"test "a large frame" {
  let s = "ab"
  var n = 0
  if s.len() > 2 {
    n = LONG.len()
  }
  assert("{s}{n}{s}" == "ab0ab")
}
"#,
    );
    let measured = frames("test", &text, Mode::Tests);
    assert_eq!(measured.deep, 1, "functions that check");
    let dir = directory("test");
    std::fs::write(dir.join("program.tarn"), &text).expect("write the program");
    let expected = "ok    program.tarn: a large frame\n\n1 test: 1 passed, 0 failed\n";
    for (which, args) in [
        ("the interpreter", &["test", "program.tarn"][..]),
        ("machine code", &["test", "--native", "program.tarn"]),
    ] {
        let got = tarn(&dir, args, false);
        assert_eq!(got.err, "", "{which}: standard error");
        assert_eq!(got.out, expected, "{which}: standard output");
        assert_eq!(got.code, 0, "{which}: exit status");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
