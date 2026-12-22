//! The programs in `apps/`, written in Tarn: a grep, a JSON formatter and an
//! interpreter for Lox.
//!
//! Each is run three ways, like the programs of `tests/programs.rs`: with the
//! interpreter, as machine code, and as machine code that checks its
//! reference counting. All three must behave exactly as recorded.
//!
//! - `apps/lox/tests/*.lox` say what they expect in comments:
//!   `// expect: LINE` for a line of output,
//!   `// expect runtime error: MESSAGE` on the line where the script stops,
//!   `// Error at 'x': MESSAGE` on a line with a syntax error, or
//!   `// [line N] Error ...` where the line number has to be given.
//! - `apps/*/tests/cases.txt` are transcripts: `$ ` starts a command, `< `
//!   gives a line of standard input, `> ` a line of expected output (`>~`
//!   for a last line without a newline), `! ` a line of expected error
//!   output and `? ` the exit status if it is not 0. Set `TARN_BLESS=1` to
//!   rewrite the expectations of the transcripts with what the interpreter
//!   does, then read the diff.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

const TARN: &str = env!("CARGO_BIN_EXE_tarn");
const LEAK_LINE: &str = "TARN_LEAKS: 0 objects alive at exit\n";

#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    Interpreter,
    Native,
    Checked,
}

const MODES: [Mode; 3] = [Mode::Interpreter, Mode::Native, Mode::Checked];

#[derive(Debug, PartialEq, Clone, Default)]
struct Outcome {
    out: String,
    err: String,
    code: i32,
}

fn source(app: &str) -> PathBuf {
    Path::new("apps").join(app).join(format!("{app}.tarn"))
}

fn scratch() -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("apps-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create a scratch directory");
    dir
}

/// The app as a native program, built once.
fn native(app: &str) -> PathBuf {
    static BUILT: [OnceLock<PathBuf>; 3] = [OnceLock::new(), OnceLock::new(), OnceLock::new()];
    let slot = match app {
        "lox" => 0,
        "grep" => 1,
        "jsonfmt" => 2,
        _ => panic!("unknown app {app}"),
    };
    BUILT[slot]
        .get_or_init(|| {
            let out = scratch().join(app);
            let built = Command::new(TARN)
                .arg("build")
                .arg(source(app))
                .arg("-o")
                .arg(&out)
                .output()
                .expect("run tarn build");
            assert!(
                built.status.success(),
                "tarn build {app} failed:\n{}",
                String::from_utf8_lossy(&built.stderr)
            );
            out
        })
        .clone()
}

fn run(app: &str, args: &[String], input: &str, mode: Mode) -> Outcome {
    let mut command = match mode {
        Mode::Interpreter => {
            let mut c = Command::new(TARN);
            c.arg("run").arg(source(app));
            c
        }
        Mode::Native | Mode::Checked => Command::new(native(app)),
    };
    if mode == Mode::Checked {
        command.env("TARN_LEAKS", "1");
    } else {
        command.env_remove("TARN_LEAKS");
    }
    let mut child = command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start the program");
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(input.as_bytes());
    }
    let output = child.wait_with_output().expect("wait for the program");
    let mut err = String::from_utf8_lossy(&output.stderr).into_owned();
    if mode == Mode::Checked {
        // Checking adds one line, which must say that nothing is left.
        match err.strip_suffix(LEAK_LINE) {
            Some(rest) => err = rest.to_string(),
            None => err += "\n(the program did not end with no object alive)\n",
        }
    }
    Outcome {
        out: String::from_utf8_lossy(&output.stdout).into_owned(),
        err,
        code: output.status.code().unwrap_or(-1),
    }
}

fn describe(what: &str, mode: Mode, want: &Outcome, got: &Outcome) -> String {
    let mut text = format!("{what} ({mode:?}):\n");
    if want.code != got.code {
        text += &format!("  exit status {}, expected {}\n", got.code, want.code);
    }
    if want.out != got.out {
        text += &format!("--- expected output\n{}\n--- got\n{}\n", want.out, got.out);
    }
    if want.err != got.err {
        text += &format!("--- expected errors\n{}\n--- got\n{}\n", want.err, got.err);
    }
    text
}

// ---- Lox ----

/// What the comments of a Lox script say it does.
fn lox_expectation(text: &str) -> Outcome {
    let mut want = Outcome::default();
    for (index, line) in text.lines().enumerate() {
        let number = index + 1;
        // The first marker counts: a line of output may itself contain `//`.
        let after = |marker: &str| line.find(marker).map(|at| &line[at + marker.len()..]);
        if let Some(rest) = after("// expect runtime error: ") {
            want.err += &format!("{rest}\n[line {number}]\n");
            want.code = 70;
        } else if let Some(rest) = after("// expect: ") {
            want.out += rest;
            want.out.push('\n');
        } else if line.ends_with("// expect:") {
            want.out.push('\n');
        } else if let Some(rest) = after("// [line ") {
            want.err += &format!("[line {rest}\n");
            want.code = 65;
        } else if let Some(rest) = after("// Error") {
            want.err += &format!("[line {number}] Error{rest}\n");
            want.code = 65;
        }
    }
    want
}

#[test]
fn lox_scripts_do_what_their_comments_say() {
    let mut scripts: Vec<PathBuf> = std::fs::read_dir("apps/lox/tests")
        .expect("read apps/lox/tests")
        .map(|entry| entry.expect("read an entry").path())
        .filter(|path| path.extension().is_some_and(|e| e == "lox"))
        .collect();
    scripts.sort();
    assert!(scripts.len() >= 30, "only {} Lox scripts", scripts.len());
    let mut problems = String::new();
    let mut expected_lines = 0;
    for script in &scripts {
        let text = std::fs::read_to_string(script).expect("read a script");
        let want = lox_expectation(&text);
        expected_lines += want.out.lines().count() + want.err.lines().count();
        let args = [script.display().to_string()];
        for mode in MODES {
            let got = run("lox", &args, "", mode);
            if got != want {
                problems += &describe(&script.display().to_string(), mode, &want, &got);
            }
        }
    }
    assert!(problems.is_empty(), "{problems}");
    assert!(
        expected_lines >= 300,
        "only {expected_lines} expected lines"
    );
}

#[test]
fn lox_reports_wrong_usage_and_missing_files() {
    for mode in MODES {
        let none = run("lox", &[], "", mode);
        assert_eq!(
            (none.code, none.err.as_str()),
            (64, "usage: lox SCRIPT\n"),
            "{mode:?}"
        );
        let missing = run("lox", &["apps/lox/tests/no-such.lox".to_string()], "", mode);
        assert_eq!(missing.code, 66, "{mode:?}");
        assert_eq!(
            missing.err, "apps/lox/tests/no-such.lox: no such file or directory\n",
            "{mode:?}"
        );
    }
}

// ---- Transcripts ----

struct Case {
    command: String,
    input: String,
    want: Outcome,
}

/// Splits a command line at spaces; quotes of either kind keep spaces.
fn words(command: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut started = false;
    let mut quote = None;
    for c in command.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => word.push(c),
            None if c == '\'' || c == '"' => {
                quote = Some(c);
                started = true;
            }
            None if c == ' ' => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            None => {
                word.push(c);
                started = true;
            }
        }
    }
    assert!(quote.is_none(), "unclosed quote in `{command}`");
    if started {
        words.push(word);
    }
    words
}

fn read_cases(path: &Path) -> (Vec<String>, Vec<Case>) {
    let text = std::fs::read_to_string(path).expect("read a transcript");
    let mut header = Vec::new();
    let mut cases: Vec<Case> = Vec::new();
    for line in text.lines() {
        if let Some(command) = line.strip_prefix("$ ") {
            cases.push(Case {
                command: command.to_string(),
                input: String::new(),
                want: Outcome::default(),
            });
            continue;
        }
        let Some(case) = cases.last_mut() else {
            header.push(line.to_string());
            continue;
        };
        if let Some(rest) = line.strip_prefix("< ") {
            case.input += rest;
            case.input.push('\n');
        } else if line == "<" {
            case.input.push('\n');
        } else if let Some(rest) = line.strip_prefix(">~ ") {
            case.want.out += rest;
        } else if let Some(rest) = line.strip_prefix("> ") {
            case.want.out += rest;
            case.want.out.push('\n');
        } else if line == ">" {
            case.want.out.push('\n');
        } else if let Some(rest) = line.strip_prefix("! ") {
            case.want.err += rest;
            case.want.err.push('\n');
        } else if let Some(rest) = line.strip_prefix("? ") {
            case.want.code = rest.trim().parse().expect("a number after `? `");
        } else {
            assert!(
                line.is_empty() || line.starts_with('#'),
                "{}: cannot read the line `{line}`",
                path.display()
            );
        }
    }
    (header, cases)
}

fn write_cases(path: &Path, header: &[String], cases: &[Case]) {
    let mut text = String::new();
    for line in header {
        text += line;
        text.push('\n');
    }
    for case in cases {
        text += &format!("$ {}\n", case.command);
        for line in case.input.lines() {
            text += if line.is_empty() { "<" } else { "< " };
            text += line;
            text.push('\n');
        }
        let mut rest = case.want.out.as_str();
        while !rest.is_empty() {
            match rest.split_once('\n') {
                Some((line, more)) => {
                    text += if line.is_empty() { ">" } else { "> " };
                    text += line;
                    text.push('\n');
                    rest = more;
                }
                None => {
                    text += &format!(">~ {rest}\n");
                    rest = "";
                }
            }
        }
        for line in case.want.err.lines() {
            text += &format!("! {line}\n");
        }
        if case.want.code != 0 {
            text += &format!("? {}\n", case.want.code);
        }
        text.push('\n');
    }
    std::fs::write(path, text).expect("write a transcript");
}

fn transcript(app: &str, at_least: usize) {
    let path = Path::new("apps").join(app).join("tests/cases.txt");
    let (header, mut cases) = read_cases(&path);
    assert!(
        cases.len() >= at_least,
        "only {} cases for {app}",
        cases.len()
    );
    let blessing = std::env::var_os("TARN_BLESS").is_some();
    let mut problems = String::new();
    for case in &mut cases {
        let mut args = words(&case.command);
        assert_eq!(
            args.remove(0),
            app,
            "{}: a command starts with `{app}`",
            path.display()
        );
        if blessing {
            case.want = run(app, &args, &case.input, Mode::Interpreter);
        }
        for mode in MODES {
            let got = run(app, &args, &case.input, mode);
            if got != case.want {
                problems += &describe(&format!("$ {}", case.command), mode, &case.want, &got);
            }
        }
    }
    if blessing {
        write_cases(&path, &header, &cases);
    }
    assert!(problems.is_empty(), "{problems}");
}

#[test]
fn grep_does_what_its_transcript_says() {
    transcript("grep", 40);
}

#[test]
fn jsonfmt_does_what_its_transcript_says() {
    transcript("jsonfmt", 20);
}

#[test]
fn jsonfmt_rewrites_files_in_place() {
    for mode in MODES {
        let dir = scratch().join(format!("write-{mode:?}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create a directory");
        let messy = dir.join("messy.json");
        let tidy = dir.join("tidy.json");
        std::fs::write(&messy, "{\"b\":[1,2],\n\n\"a\":null}").expect("write");
        std::fs::write(&tidy, "[\n  1\n]\n").expect("write");
        let files = [messy.display().to_string(), tidy.display().to_string()];

        let mut check = vec!["--check".to_string()];
        check.extend(files.iter().cloned());
        let before = run("jsonfmt", &check, "", mode);
        assert_eq!(before.code, 1, "{mode:?}: {before:?}");
        assert_eq!(before.out, format!("{}\n", files[0]), "{mode:?}");

        let mut write = vec!["--write".to_string(), "--sort-keys".to_string()];
        write.extend(files.iter().cloned());
        let wrote = run("jsonfmt", &write, "", mode);
        assert_eq!(wrote, Outcome::default(), "{mode:?}");
        let text = std::fs::read_to_string(&messy).expect("read");
        assert_eq!(
            text, "{\n  \"a\": null,\n  \"b\": [\n    1,\n    2\n  ]\n}\n",
            "{mode:?}"
        );
        assert_eq!(
            std::fs::read_to_string(&tidy).expect("read"),
            "[\n  1\n]\n",
            "{mode:?}"
        );

        let after = run("jsonfmt", &check, "", mode);
        assert_eq!(after, Outcome::default(), "{mode:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// ---- Tests written in Tarn ----

#[test]
fn the_tests_inside_the_apps_pass() {
    let run = |extra: &[&str], leaks: bool| {
        let mut command = Command::new(TARN);
        if leaks {
            command.env("TARN_LEAKS", "1");
        } else {
            command.env_remove("TARN_LEAKS");
        }
        let output = command
            .arg("test")
            .args(extra)
            .arg("apps/grep/regex_test.tarn")
            .arg("apps/lox/lox_test.tarn")
            .output()
            .expect("run tarn test");
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        assert!(
            output.status.success(),
            "tarn test {extra:?} failed:\n{text}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        text
    };
    let interpreted = run(&[], false);
    assert!(interpreted.contains("0 failed"), "{interpreted}");
    assert_eq!(run(&["--native"], false), interpreted);
    assert_eq!(run(&["--native"], true), interpreted);
}
