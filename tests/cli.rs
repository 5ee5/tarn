//! Tests of the `tarn` binary itself: exit codes, what goes to which stream,
//! and what happens to the files.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

fn tarn(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tarn"))
        .args(args)
        .output()
        .expect("run tarn")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// A fresh directory for one test.
fn scratch(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("cli-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch directory");
    dir
}

const MESSY: &str = "fn  main( w:World ){\n    w.out.print( \"hi\" )\n}\n";
const TIDY: &str = "fn main(w: World) {\n  w.out.print(\"hi\")\n}\n";
const BROKEN: &str = "fn main() {\n  let x = (1 + 2\n}\n";

#[test]
fn fmt_rewrites_files_and_check_only_reports() {
    let dir = scratch("fmt");
    let messy = dir.join("messy.tarn");
    let tidy = dir.join("tidy.tarn");
    std::fs::write(&messy, MESSY).unwrap();
    std::fs::write(&tidy, TIDY).unwrap();

    // --check names the file that would change, changes nothing, exits 1.
    let out = tarn(&["fmt", "--check", dir.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(text(&out.stdout).trim(), messy.to_str().unwrap());
    assert_eq!(std::fs::read_to_string(&messy).unwrap(), MESSY);

    // Without --check the directory is formatted in place.
    let out = tarn(&["fmt", dir.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(std::fs::read_to_string(&messy).unwrap(), TIDY);
    assert_eq!(std::fs::read_to_string(&tidy).unwrap(), TIDY);

    // Now there is nothing left to do.
    let out = tarn(&["fmt", "--check", dir.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stdout.is_empty());
}

#[test]
fn fmt_leaves_a_file_with_syntax_errors_alone() {
    let dir = scratch("fmt-broken");
    let file = dir.join("broken.tarn");
    std::fs::write(&file, BROKEN).unwrap();
    let out = tarn(&["fmt", file.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).contains("error: this `(` is never closed"),
        "{}",
        text(&out.stderr)
    );
    assert!(text(&out.stderr).contains("broken.tarn:2:11"));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), BROKEN);
}

#[test]
fn fmt_filters_standard_input() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_tarn"))
        .args(["fmt", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run tarn");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(MESSY.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(text(&out.stdout), TIDY);
}

#[test]
fn check_reports_errors_on_standard_error_with_status_1() {
    let dir = scratch("check");
    let good = dir.join("good.tarn");
    let bad = dir.join("bad.tarn");
    std::fs::write(&good, TIDY).unwrap();
    std::fs::write(&bad, BROKEN).unwrap();

    let out = tarn(&["check", good.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stdout.is_empty() && out.stderr.is_empty());

    let out = tarn(&["check", good.to_str().unwrap(), bad.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let err = text(&out.stderr);
    assert!(
        err.contains("bad.tarn:2:11") && err.ends_with("1 error\n"),
        "{err}"
    );
    // Output that is not a terminal carries no colour codes.
    assert!(!err.contains('\x1b'));
}

#[test]
fn check_reports_type_errors() {
    let dir = scratch("check_types");
    let file = dir.join("types.tarn");
    std::fs::write(&file, "fn double(n: Int) -> Int => n * 2\n\nfn main(w: World) {\n  w.out.print(double(\"2\"))\n}\n").unwrap();
    let out = tarn(&["check", file.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    let err = text(&out.stderr);
    assert!(
        err.contains("types.tarn:4:22") && err.contains("expected `Int`, found `Str`"),
        "{err}"
    );
    assert!(err.ends_with("2 errors\n"), "{err}");
}

/// A directory is a set of programs. A module in a subdirectory names its
/// neighbours from the root of the program, so it can be checked only as
/// part of the program that imports it.
#[test]
fn check_treats_imported_files_as_modules_of_their_program() {
    let dir = scratch("check_modules");
    std::fs::create_dir_all(dir.join("util")).unwrap();
    std::fs::write(
        dir.join("main.tarn"),
        "use util.text\n\nfn main(w: World) {\n  w.out.print(text.shout(\"hi\"))\n}\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("util/text.tarn"),
        "use util.marks\n\npub fn shout(s: Str) -> Str => s.to_upper() + marks.bang()\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("util/marks.tarn"),
        "pub fn bang() -> Str => \"!\"\n",
    )
    .unwrap();
    let out = tarn(&["check", dir.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));

    // An error in a module is reported once, through the program.
    std::fs::write(dir.join("util/marks.tarn"), "pub fn bang() -> Str => 1\n").unwrap();
    let out = tarn(&["check", dir.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    let err = text(&out.stderr);
    assert!(
        err.contains("marks.tarn:1:25") && err.ends_with("1 error\n"),
        "{err}"
    );
}

#[test]
fn the_examples_pass_check_and_fmt_check() {
    let out = tarn(&["check", "examples"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let out = tarn(&["fmt", "--check", "examples"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stdout));
}

#[test]
fn usage_errors_exit_with_status_2() {
    assert_eq!(tarn(&[]).status.code(), Some(2));
    assert_eq!(tarn(&["frobnicate"]).status.code(), Some(2));
    assert_eq!(tarn(&["fmt"]).status.code(), Some(2));
    assert_eq!(tarn(&["check", "no/such/file.tarn"]).status.code(), Some(2));
    let out = tarn(&["--help"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(text(&out.stdout).contains("tarn fmt"));
}

#[test]
fn run_reports_errors_instead_of_running() {
    let dir = scratch("run-errors");
    let file = dir.join("bad.tarn");
    std::fs::write(
        &file,
        "fn main(w: World) {\n  w.out.print(\"before\")\n  w.out.print(1 + \"x\")\n}\n",
    )
    .unwrap();
    let out = tarn(&["run", file.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    // Nothing of the program ran.
    assert_eq!(text(&out.stdout), "");
    let err = text(&out.stderr);
    assert!(
        err.contains("bad.tarn:3:") && err.ends_with("1 error\n"),
        "{err}"
    );

    // A file without `main` is not a program.
    let lib = dir.join("lib.tarn");
    std::fs::write(&lib, "pub fn one() -> Int => 1\n").unwrap();
    let out = tarn(&["run", lib.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).contains("has no `main` function"),
        "{}",
        text(&out.stderr)
    );

    assert_eq!(tarn(&["run"]).status.code(), Some(2));
    assert_eq!(tarn(&["run", "no/such/file.tarn"]).status.code(), Some(2));
}

#[test]
fn run_gives_the_program_its_files() {
    let dir = scratch("run-files");
    let program = dir.join("files.tarn");
    std::fs::write(
        &program,
        r#"fn main(w: World) -> Result[(), Str] {
  let fs = w.fs.sub(w.args[0])
  fs.write("notes.txt", "one\n")?
  fs.append("notes.txt", "two\n")?
  fs.make_dir("deep")?
  fs.write("deep/inner.txt", "inner")?
  w.out.print("{fs.read("notes.txt")?.lines()}")
  w.out.print("{fs.list("")?} {fs.list("deep")?}")
  w.out.print("{fs.remove("deep")}")
  fs.remove("deep/inner.txt")?
  fs.remove("deep")?
  w.out.print("{fs.list("")?} {fs.exists("deep")} {fs.is_dir("")}")
  w.out.print("{fs.make_dir("notes.txt")} {fs.read("../files.tarn").is_err()}")
  w.fs.write("{w.args[0]}/direct.txt", "direct")
}
"#,
    )
    .unwrap();
    let work = dir.join("work");
    std::fs::create_dir(&work).unwrap();
    let out = tarn(&["run", program.to_str().unwrap(), work.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(
        text(&out.stdout),
        "[\"one\", \"two\"]\n[\"deep\", \"notes.txt\"] [\"inner.txt\"]\nErr(\"deep: directory not empty\")\n\
         [\"notes.txt\"] false true\nErr(\"notes.txt: already exists\") true\n"
    );
    assert_eq!(
        std::fs::read_to_string(work.join("notes.txt")).unwrap(),
        "one\ntwo\n"
    );
    assert_eq!(
        std::fs::read_to_string(work.join("direct.txt")).unwrap(),
        "direct"
    );
    assert!(!work.join("deep").exists());
}

#[test]
fn test_runs_the_tests_of_each_file() {
    let dir = scratch("test");
    std::fs::write(
        dir.join("mixed.tarn"),
        "use helper\n\ntest \"passes\" {\n  assert helper.two() == 2\n}\n\n\
         test \"fails\" {\n  let xs = [1]\n  assert xs[0] == 2, \"wrong\"\n}\n\n\
         test \"stops\" {\n  let xs: List[Int] = []\n  assert xs[3] == 0\n}\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("helper.tarn"),
        "pub fn two() -> Int => 2\n\ntest \"helper\" {\n  assert two() == 2\n}\n",
    )
    .unwrap();
    let mixed = dir.join("mixed.tarn");
    let mixed = mixed.to_str().unwrap();

    // One file: its own tests, not those of the module it imports.
    let out = tarn(&["test", mixed]);
    assert_eq!(out.status.code(), Some(1));
    let report = text(&out.stdout);
    let expected = format!(
        "ok    {mixed}: passes\n\
         FAIL  {mixed}: fails\n      assertion failed: xs[0] == 2: wrong\n        left:  1\n        right: 2\n      at {mixed}:9:3\n\
         FAIL  {mixed}: stops\n      index 3 is out of bounds for a list of length 0\n      at {mixed}:14:10\n\
         \n3 tests: 1 passed, 2 failed\n"
    );
    assert_eq!(report, expected);

    // A directory: every file, each test once.
    let out = tarn(&["test", dir.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stdout).ends_with("\n4 tests: 2 passed, 2 failed\n"),
        "{}",
        text(&out.stdout)
    );

    // A file that does not check is reported and fails the run.
    std::fs::write(
        dir.join("broken.tarn"),
        "test \"t\" {\n  assert 1 == \"one\"\n}\n",
    )
    .unwrap();
    let helper = dir.join("helper.tarn");
    let broken = dir.join("broken.tarn");
    let out = tarn(&["test", helper.to_str().unwrap(), broken.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).contains("broken.tarn:2:"),
        "{}",
        text(&out.stderr)
    );
    assert!(
        text(&out.stdout).ends_with("\n1 test: 1 passed, 0 failed\n1 file could not be checked\n"),
        "{}",
        text(&out.stdout)
    );

    let out = tarn(&["test", helper.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(tarn(&["test"]).status.code(), Some(2));
    assert_eq!(tarn(&["test", "no/such/dir"]).status.code(), Some(2));
}
