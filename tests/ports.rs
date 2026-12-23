//! The Lox interpreter of `apps/lox`, written again in C and in Python:
//! `bench/lox.c` and `bench/lox.py`.
//!
//! The benchmarks time the three against each other (`docs/BENCHMARKS.md`),
//! which means something only while they are the same program. So each port
//! is run in every case of [`cases`] and must do what the Tarn program does:
//! the same standard output, the same standard error and the same exit
//! status or signal, byte for byte. The cases are
//!
//! - every script of `apps/lox/tests` and the script of the benchmark
//!   (`bench/lox.lox`);
//! - scripts written by this test that nest deeper than the 8 MiB of stack
//!   a process starts with can hold, in the evaluator and in the parser:
//!   the three programs run on 1 GiB each;
//! - no argument, and arguments that cannot be read as a script, each for
//!   another reason;
//! - standard output that takes nothing (`/dev/full`), and a pipe that
//!   nobody reads.
//!
//! The Tarn program is built once as machine code and run that way: the
//! interpreter of a debug build would need minutes for the benchmark script.
//! That the machine code does what the interpreter does, and what the
//! comments of the scripts say, is tested in `tests/apps.rs`.
//!
//! The C port needs a C compiler (`gcc`, as in `bench/run.py`, or else `cc`)
//! and the Python port `python3`, 3.10 or later. Where one is missing its
//! test says so (`support/skip.rs`: a `SKIPPED` line in the output, or a
//! failure if `TARN_MUST_RUN` names `ports`) and passes.

#[path = "support/skip.rs"]
mod skip;

use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

const TARN: &str = env!("CARGO_BIN_EXE_tarn");
const BENCHMARK: &str = "bench/lox.lox";
/// The signal for writing into a pipe that nobody reads.
const SIGPIPE: i32 = 13;

/// Where the standard output of the program goes.
#[derive(Clone, Copy)]
enum Sink {
    /// To this test, which compares it.
    Read,
    /// To a file that takes nothing.
    Full,
    /// Into a pipe that nobody reads.
    Unread,
}

/// One way to start the program: a name for messages, its arguments and
/// its standard output.
struct Case {
    name: String,
    args: Vec<String>,
    sink: Sink,
}

#[derive(PartialEq)]
struct Outcome {
    out: Vec<u8>,
    err: Vec<u8>,
    /// `None` if a signal ended the program.
    code: Option<i32>,
    /// The signal that ended the program, if one did.
    signal: Option<i32>,
}

fn scratch() -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("ports-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create a scratch directory");
    dir
}

fn have(program: &str, args: &[&str]) -> bool {
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .is_ok_and(|o| o.status.success())
}

/// A script made here, in the scratch directory.
fn written(name: &str, text: &str) -> String {
    let path = scratch().join(name);
    std::fs::write(&path, text).expect("write a script");
    path.display().to_string()
}

/// Scripts that need more stack than a process starts with (8 MiB), in the
/// C version too, which needs the least: a call 2,999 calls deep inside
/// 30 additions at each depth, inside 30 calls, inside 30 blocks; and 20,000
/// parentheses, for the parser.
fn deep() -> Vec<(&'static str, String)> {
    let nest = |open: &str, inside: &str, close: &str, times: usize| {
        format!("{}{inside}{}", open.repeat(times), close.repeat(times))
    };
    vec![
        (
            "additions.lox",
            format!(
                "fun f(n) {{ if (n == 0) return 0; return {}; }}\nprint f(2999);\n",
                nest("1+(", "f(n - 1)", ")", 30)
            ),
        ),
        (
            // Never comes back: the limit of Lox on calls ends it.
            "calls.lox",
            format!(
                "fun id(x) {{ return x; }}\nfun f() {{ return {}; }}\nf();\n",
                nest("id(", "f()", ")", 30)
            ),
        ),
        (
            "blocks.lox",
            format!(
                "fun f(n) {{ if (n == 0) return 0; {} }}\nprint f(2999);\n",
                nest("{ ", "return f(n - 1) + 1; ", "} ", 30)
            ),
        ),
        (
            "parentheses.lox",
            format!("print {};\n", nest("(", "1", ")", 20_000)),
        ),
    ]
}

fn cases() -> Vec<Case> {
    let mut scripts: Vec<PathBuf> = std::fs::read_dir("apps/lox/tests")
        .expect("read apps/lox/tests")
        .map(|entry| entry.expect("read an entry").path())
        .filter(|path| path.extension().is_some_and(|e| e == "lox"))
        .collect();
    scripts.sort();
    assert!(scripts.len() >= 40, "only {} Lox scripts", scripts.len());
    scripts.push(PathBuf::from(BENCHMARK));
    let mut cases: Vec<Case> = scripts
        .iter()
        .map(|script| Case {
            name: script.display().to_string(),
            args: vec![script.display().to_string()],
            sink: Sink::Read,
        })
        .collect();
    for (name, text) in deep() {
        cases.push(Case {
            name: format!("deep {name}"),
            args: vec![written(name, &text)],
            sink: Sink::Read,
        });
    }

    cases.push(Case {
        name: "no argument".to_string(),
        args: Vec::new(),
        sink: Sink::Read,
    });
    // What cannot be read, each for a reason of its own. (The words for
    // the reasons are a table in each program.)
    let link = scratch().join("link.lox");
    if !link.is_symlink() {
        std::os::unix::fs::symlink("link.lox", &link).expect("make a symbolic link");
    }
    for (name, path) in [
        (
            "a file that is not there",
            "apps/lox/tests/no-such.lox".to_string(),
        ),
        ("a directory", "apps/lox/tests".to_string()),
        (
            "a file inside a file",
            "apps/lox/tests/empty.lox/x.lox".to_string(),
        ),
        (
            "a name too long",
            format!("apps/lox/tests/{}.lox", "n".repeat(300)),
        ),
        ("a link to itself", link.display().to_string()),
    ] {
        cases.push(Case {
            name: name.to_string(),
            args: vec![path],
            sink: Sink::Read,
        });
    }

    // Output that cannot be written: more of it than any of the three
    // keeps before writing, and then a runtime error; and one line.
    let much = written(
        "much.lox",
        "for (var i = 0; i < 20000; i = i + 1) print i;\nprint nil + 1;\n",
    );
    let little = written("little.lox", "print 1;\nprint nil + 1;\n");
    for (script, text) in [(&much, "much"), (&little, "one line of")] {
        for (sink, to) in [
            (Sink::Full, "to a file that takes nothing"),
            (Sink::Unread, "into a pipe that nobody reads"),
        ] {
            cases.push(Case {
                name: format!("{text} output {to}"),
                args: vec![script.clone()],
                sink,
            });
        }
    }
    cases
}

fn run(mut program: Command, case: &Case) -> Outcome {
    program
        .args(&case.args)
        .env_remove("TARN_LEAKS")
        .stdin(Stdio::null());
    match case.sink {
        Sink::Read => {}
        Sink::Full => {
            let full = std::fs::File::options().write(true).open("/dev/full");
            program.stdout(full.expect("open /dev/full"));
        }
        Sink::Unread => {
            // The reading end is closed before the program starts.
            let (reader, writer) = std::io::pipe().expect("make a pipe");
            drop(reader);
            program.stdout(writer);
        }
    }
    let output = program.output().expect("start the program");
    Outcome {
        out: output.stdout,
        err: output.stderr,
        code: output.status.code(),
        signal: output.status.signal(),
    }
}

/// What the Tarn program does in every case. Found out once, for both tests.
fn reference() -> &'static [(Case, Outcome)] {
    static REFERENCE: OnceLock<Vec<(Case, Outcome)>> = OnceLock::new();
    REFERENCE.get_or_init(|| {
        let program = scratch().join("lox-tarn");
        let built = Command::new(TARN)
            .args(["build", "apps/lox/lox.tarn", "-o"])
            .arg(&program)
            .output()
            .expect("run tarn build");
        assert!(
            built.status.success(),
            "tarn build apps/lox/lox.tarn failed:\n{}",
            String::from_utf8_lossy(&built.stderr)
        );
        let reference: Vec<(Case, Outcome)> = cases()
            .into_iter()
            .map(|case| {
                let outcome = run(Command::new(&program), &case);
                (case, outcome)
            })
            .collect();
        // Three programs that all do nothing would agree as well, and so
        // would three that all break down.
        for status in [0, 64, 65, 66, 70] {
            assert!(
                reference.iter().any(|(_, o)| o.code == Some(status)),
                "the Tarn program ends with status {status} in no case"
            );
        }
        // It ends as a Lox interpreter ends and never by a fault of its
        // own; without its output where that cannot be written; and by the
        // signal where nobody reads it.
        for (case, outcome) in &reference {
            let ended = (outcome.code, outcome.signal);
            let right = match case.sink {
                Sink::Read => matches!(ended, (Some(0 | 64 | 65 | 66 | 70), None)),
                Sink::Full => ended == (Some(70), None),
                Sink::Unread => ended == (None, Some(SIGPIPE)),
            };
            assert!(
                right,
                "{}: the Tarn program ends with {}",
                case.name,
                status(outcome)
            );
        }
        let lines = |text: &[u8]| text.iter().filter(|b| **b == b'\n').count();
        let printed: usize = reference
            .iter()
            .map(|(_, o)| lines(&o.out) + lines(&o.err))
            .sum();
        assert!(
            printed >= 300,
            "the Tarn program prints only {printed} lines"
        );
        let benchmark = reference.iter().find(|(case, _)| case.name == BENCHMARK);
        assert!(
            benchmark.is_some_and(|(_, o)| o.code == Some(0) && lines(&o.out) >= 5),
            "the Tarn program does not run {BENCHMARK} to its end"
        );
        reference
    })
}

fn status(outcome: &Outcome) -> String {
    match (outcome.code, outcome.signal) {
        (Some(code), _) => format!("status {code}"),
        (None, Some(signal)) => format!("signal {signal}"),
        (None, None) => "no status".to_string(),
    }
}

/// Where two texts differ: the first line that is not the same in both, with
/// every byte that is not printable written as an escape, and both texts in
/// full if they are short.
fn difference(stream: &str, port: &str, want: &[u8], got: &[u8]) -> String {
    let want_lines: Vec<&[u8]> = want.split_inclusive(|b| *b == b'\n').collect();
    let got_lines: Vec<&[u8]> = got.split_inclusive(|b| *b == b'\n').collect();
    let at = want_lines
        .iter()
        .zip(&got_lines)
        .position(|(a, b)| a != b)
        .unwrap_or(want_lines.len().min(got_lines.len()));
    let show = |lines: &[&[u8]]| match lines.get(at) {
        Some(line) => format!("\"{}\"", line.escape_ascii()),
        None => "nothing more".to_string(),
    };
    let mut text = format!(
        "  {stream} differs first in line {}:\n    Tarn: {}\n    {port}: {}\n",
        at + 1,
        show(&want_lines),
        show(&got_lines)
    );
    text += &format!(
        "  ({} lines from Tarn, {} from {port})\n",
        want_lines.len(),
        got_lines.len()
    );
    if want_lines.len() <= 20 && got_lines.len() <= 20 {
        let whole = |bytes: &[u8]| {
            let mut all = String::from_utf8_lossy(bytes).into_owned();
            if !all.is_empty() && !all.ends_with('\n') {
                all += "\n(no newline at the end)\n";
            }
            all
        };
        text += &format!(
            "--- {stream} of the Tarn program\n{}--- {stream} of the {port} program\n{}---\n",
            whole(want),
            whole(got)
        );
    }
    text
}

/// Runs a port in every case and requires what the Tarn program did.
/// `start` gives the command without the arguments of the case.
fn compare(port: &str, start: &dyn Fn() -> Command) {
    let mut problems = String::new();
    for (case, want) in reference() {
        let got = run(start(), case);
        if got == *want {
            continue;
        }
        problems += &format!(
            "{}: the {port} program does not do what the Tarn program does\n",
            case.name
        );
        if (got.code, got.signal) != (want.code, want.signal) {
            problems += &format!(
                "  it ends with {}, the Tarn program with {}\n",
                status(&got),
                status(want)
            );
        }
        if got.out != want.out {
            problems += &difference("standard output", port, &want.out, &got.out);
        }
        if got.err != want.err {
            problems += &difference("standard error", port, &want.err, &got.err);
        }
    }
    assert!(problems.is_empty(), "{problems}");
}

#[test]
fn the_c_port_does_what_the_tarn_program_does() {
    // The compiler of the benchmarks first.
    let Some(compiler) = ["gcc", "cc"]
        .into_iter()
        .find(|compiler| have(compiler, &["--version"]))
    else {
        skip::skip(
            "ports",
            "the_c_port_does_what_the_tarn_program_does",
            "a C compiler (`gcc` or `cc`)",
        );
        return;
    };
    let program = scratch().join("lox-c");
    let built = Command::new(compiler)
        .args(["-O2", "-Wall", "-Wextra", "-Werror", "-o"])
        .arg(&program)
        .args(["bench/lox.c", "-lm"])
        .output()
        .expect("the C compiler runs");
    assert!(
        built.status.success(),
        "{compiler} does not compile bench/lox.c without a warning:\n{}",
        String::from_utf8_lossy(&built.stderr)
    );
    compare("C", &|| Command::new(&program));
}

#[test]
fn the_python_port_does_what_the_tarn_program_does() {
    // `bench/lox.py` uses `match`.
    let new_enough = "import sys; sys.exit(0 if sys.version_info >= (3, 10) else 1)";
    if !have("python3", &["-c", new_enough]) {
        skip::skip(
            "ports",
            "the_python_port_does_what_the_tarn_program_does",
            "`python3` (3.10 or later)",
        );
        return;
    }
    compare("Python", &|| {
        let mut python = Command::new("python3");
        python.arg("bench/lox.py");
        python
    });
}
