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
