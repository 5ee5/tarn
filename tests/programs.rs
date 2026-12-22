//! Whole programs, run through the `tarn` binary.
//!
//! Every `tests/run/**/NAME.tarn` is run and its standard output, standard
//! error and exit status are compared with the files beside it:
//!
//! - `NAME.out`: standard output (required)
//! - `NAME.err`: standard error (absent: nothing may be written)
//! - `NAME.code`: exit status (absent: 0)
//! - `NAME.in`: standard input (absent: empty)
//! - `NAME.args`: arguments of the program, one per line
//!
//! The programs in `examples/` are cases too; their files are under
//! `tests/examples/`. Set `TARN_BLESS=1` to record what the interpreter
//! does, then read the diff. Directories named `lib` hold modules, not cases.
//!
//! The programs run from the project root with relative paths, so the
//! positions in runtime errors are the same on every machine.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

struct Case {
    /// The program, relative to the project root.
    program: PathBuf,
    /// Where the expected files are, without extension.
    expect: PathBuf,
}

fn walk(dir: &Path, found: &mut Vec<PathBuf>, extension: &str) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("read {}: {e}", dir.display()))
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            if path.file_name().is_some_and(|n| n != "lib") {
                walk(&path, found, extension);
            }
        } else if path.extension().is_some_and(|e| e == extension) {
            found.push(path);
        }
    }
}

fn cases() -> Vec<Case> {
    let mut cases = Vec::new();
    let mut programs = Vec::new();
    walk(Path::new("tests/run"), &mut programs, "tarn");
    for program in programs {
        let expect = program.with_extension("");
        cases.push(Case { program, expect });
    }
    // An example is a case if it has an expected output.
    let mut outputs = Vec::new();
    walk(Path::new("tests/examples"), &mut outputs, "out");
    for out in outputs {
        let expect = out.with_extension("");
        let name = expect
            .strip_prefix("tests/examples")
            .expect("under tests/examples");
        let program = Path::new("examples").join(name).with_extension("tarn");
        assert!(
            program.is_file(),
            "{} has no program {}",
            out.display(),
            program.display()
        );
        cases.push(Case { program, expect });
    }
    cases
}

struct Outcome {
    out: Vec<u8>,
    err: Vec<u8>,
    code: i32,
}

fn run(case: &Case, extra: &[&str]) -> Outcome {
    let args = std::fs::read_to_string(case.expect.with_extension("args")).unwrap_or_default();
    let input = std::fs::read(case.expect.with_extension("in")).unwrap_or_default();
    let mut child = Command::new(env!("CARGO_BIN_EXE_tarn"))
        .arg("run")
        .args(extra)
        .arg(&case.program)
        .args(args.lines())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start tarn");
    // The program may end without reading its input.
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(&input);
    }
    let output = child.wait_with_output().expect("wait for tarn");
    Outcome {
        out: output.stdout,
        err: output.stderr,
        // -1: the process was killed by a signal, which is never expected.
        code: output.status.code().unwrap_or(-1),
    }
}

fn expected(case: &Case) -> Option<Outcome> {
    let out = std::fs::read(case.expect.with_extension("out")).ok()?;
    let err = std::fs::read(case.expect.with_extension("err")).unwrap_or_default();
    let code = match std::fs::read_to_string(case.expect.with_extension("code")) {
        Ok(text) => text.trim().parse().expect("a number in .code"),
        Err(_) => 0,
    };
    Some(Outcome { out, err, code })
}

fn bless(case: &Case, got: &Outcome) {
    let write = |extension: &str, data: &[u8], keep_empty: bool| {
        let path = case.expect.with_extension(extension);
        if data.is_empty() && !keep_empty {
            let _ = std::fs::remove_file(path);
        } else {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir).expect("create directory");
            }
            std::fs::write(path, data).expect("write expectation");
        }
    };
    write("out", &got.out, true);
    write("err", &got.err, false);
    let code = if got.code == 0 {
        String::new()
    } else {
        format!("{}\n", got.code)
    };
    write("code", code.as_bytes(), false);
}

fn show(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    if text.len() > 2000 {
        format!("{}...", &text[..text.floor_char_boundary(2000)])
    } else {
        text.into_owned()
    }
}

fn compare(what: &str, case: &Case, want: &Outcome, got: &Outcome) -> Option<String> {
    let mut problems = String::new();
    if want.out != got.out {
        problems += &format!(
            "  standard output differs\n--- expected\n{}\n--- got\n{}\n",
            show(&want.out),
            show(&got.out)
        );
    }
    if want.err != got.err {
        problems += &format!(
            "  standard error differs\n--- expected\n{}\n--- got\n{}\n",
            show(&want.err),
            show(&got.err)
        );
    }
    if want.code != got.code {
        problems += &format!("  exit status: expected {}, got {}\n", want.code, got.code);
    }
    if problems.is_empty() {
        None
    } else {
        Some(format!("{} ({what}):\n{problems}", case.program.display()))
    }
}

/// Runs `job` for every case on a few threads and collects what it reports.
fn for_each_case(cases: &[Case], job: impl Fn(&Case) -> Option<String> + Sync) -> Vec<String> {
    let workers = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .min(16);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let failures = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(case) = cases.get(i) else { break };
                    if let Some(failure) = job(case) {
                        failures
                            .lock()
                            .expect("no panic while holding the lock")
                            .push(failure);
                    }
                }
            });
        }
    });
    let mut failures = failures
        .into_inner()
        .expect("no panic while holding the lock");
    failures.sort();
    failures
}

#[test]
fn programs_run_as_recorded() {
    let blessing = std::env::var_os("TARN_BLESS").is_some();
    let cases = cases();
    assert!(cases.len() >= 60, "only {} programs", cases.len());
    let failures = for_each_case(&cases, |case| {
        let got = run(case, &[]);
        if blessing {
            bless(case, &got);
            return None;
        }
        match expected(case) {
            Some(want) => compare("interpreter", case, &want, &got),
            None => Some(format!(
                "{}: no recorded output; run with TARN_BLESS=1 and read it",
                case.program.display()
            )),
        }
    });
    assert!(
        failures.is_empty(),
        "{} of {} programs differ:\n\n{}",
        failures.len(),
        cases.len(),
        failures.join("\n")
    );
}

/// Every runtime error ends the program with status 101 and names a place
/// in the program's own files, never in the standard library.
#[test]
fn runtime_errors_have_a_position_in_the_program() {
    let mut checked = 0;
    for case in cases() {
        let Some(want) = expected(&case) else {
            continue;
        };
        let err = String::from_utf8_lossy(&want.err).into_owned();
        if !err.contains("runtime error: ") {
            continue;
        }
        checked += 1;
        assert_eq!(
            want.code,
            101,
            "{}: a runtime error exits with 101",
            case.program.display()
        );
        let at = err
            .lines()
            .find_map(|l| l.strip_prefix("  at "))
            .unwrap_or_else(|| {
                panic!("{}: no position in:\n{err}", case.program.display());
            });
        let mut parts = at.rsplitn(3, ':');
        let (col, line, path) = (parts.next(), parts.next(), parts.next());
        let path =
            path.unwrap_or_else(|| panic!("{}: odd position `{at}`", case.program.display()));
        assert!(
            Path::new(path).is_file(),
            "{}: position `{at}` is not in a file of the program",
            case.program.display()
        );
        let source = std::fs::read_to_string(path).expect("read the program");
        let line: usize = line.and_then(|l| l.parse().ok()).expect("a line number");
        let col: usize = col.and_then(|c| c.parse().ok()).expect("a column number");
        let text = source
            .lines()
            .nth(line - 1)
            .unwrap_or_else(|| panic!("{}: line {line} is past the end", case.program.display()));
        assert!(
            col >= 1 && col <= text.len(),
            "{}: column {col} is outside line {line}",
            case.program.display()
        );
        assert!(
            !text.as_bytes()[col - 1].is_ascii_whitespace(),
            "{}: `{at}` points at white space",
            case.program.display()
        );
    }
    assert!(checked >= 30, "only {checked} runtime error cases");
}

/// The tests written in Tarn itself.
#[test]
fn tarn_tests_pass() {
    let output = Command::new(env!("CARGO_BIN_EXE_tarn"))
        .args(["test", "tests/std"])
        .output()
        .expect("run tarn");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "tarn test tests/std failed:\n{text}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let summary = text.lines().last().unwrap_or_default();
    assert!(summary.contains(" 0 failed"), "{summary}");
    let count: usize = summary
        .split(' ')
        .next()
        .and_then(|n| n.parse().ok())
        .unwrap_or(0);
    assert!(count >= 80, "only {count} tests ran: {summary}");
}
