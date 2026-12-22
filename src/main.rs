//! The `tarn` command-line tool.

use std::io::{IsTerminal, Read};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use tarn::check;
use tarn::diag;
use tarn::fmt;
use tarn::interp;
use tarn::source::SourceMap;

const USAGE: &str = "\
Tarn 0.1

usage:
  tarn fmt   [--check] PATH...   rewrite files in the standard style
                                 (PATH may be a directory, or - for standard input)
  tarn check PATH...             report syntax and type errors without running
                                 (each file is a program; a directory is searched)
  tarn run   FILE [ARGS...]      run a program with the interpreter
  tarn test  PATH...             run the `test` blocks of files and directories

not available yet: build, repl, lsp
";

fn main() -> ExitCode {
    // Commands that run a program need a stack as deep as its recursion.
    let runs = matches!(
        std::env::args().nth(1).as_deref(),
        Some("run" | "test" | "repl")
    );
    if runs {
        tarn::stack::with_stack(tarn::stack::RUN_STACK_BYTES, run)
    } else {
        tarn::stack::with_deep_stack(run)
    }
}

fn run() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(command) = args.first() else {
        eprint!("{USAGE}");
        return ExitCode::from(2);
    };
    let rest = &args[1..];
    match command.as_str() {
        "fmt" => cmd_fmt(rest),
        "check" => cmd_check(rest),
        "help" | "--help" | "-h" => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        "version" | "--version" | "-V" => {
            println!("tarn {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        "run" => cmd_run(rest),
        "test" => cmd_test(rest),
        "build" | "repl" | "lsp" => {
            eprintln!("tarn: `{command}` is not available yet");
            ExitCode::from(2)
        }
        other => {
            eprintln!("tarn: unknown command `{other}`\n");
            eprint!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn use_color() -> bool {
    std::io::stderr().is_terminal() && std::env::var_os("NO_COLOR").is_none()
}

/// Expands directories into the `.tarn` files below them, in sorted order.
fn collect_files(paths: &[String]) -> Result<Vec<PathBuf>, String> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .collect();
        entries.sort();
        for p in entries {
            if p.is_dir() {
                walk(&p, out)?;
            } else if p.extension().is_some_and(|e| e == "tarn") {
                out.push(p);
            }
        }
        Ok(())
    }
    let mut files = Vec::new();
    for p in paths {
        let path = Path::new(p);
        if path.is_dir() {
            walk(path, &mut files).map_err(|e| format!("{p}: {e}"))?;
        } else {
            files.push(path.to_path_buf());
        }
    }
    Ok(files)
}

fn cmd_fmt(args: &[String]) -> ExitCode {
    let check = args.iter().any(|a| a == "--check");
    let paths: Vec<String> = args.iter().filter(|a| *a != "--check").cloned().collect();
    if paths.is_empty() {
        eprintln!("tarn fmt: no files given");
        return ExitCode::from(2);
    }

    // `tarn fmt -` filters standard input to standard output, for editors.
    if paths.len() == 1 && paths[0] == "-" {
        let mut text = String::new();
        if let Err(e) = std::io::stdin().read_to_string(&mut text) {
            eprintln!("tarn fmt: {e}");
            return ExitCode::from(2);
        }
        return match fmt::format_source(&text) {
            Ok(out) => {
                print!("{out}");
                ExitCode::SUCCESS
            }
            Err(errors) => {
                let mut map = SourceMap::new();
                map.add("<stdin>", text);
                eprint!("{}", diag::render_all(&errors, &map, use_color()));
                ExitCode::from(1)
            }
        };
    }

    let files = match collect_files(&paths) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("tarn fmt: {e}");
            return ExitCode::from(2);
        }
    };
    let mut status = 0;
    for path in files {
        let shown = path.display().to_string();
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("tarn fmt: {shown}: {e}");
                status = 2;
                continue;
            }
        };
        match fmt::format_source(&text) {
            Ok(out) if out == text => {}
            Ok(out) => {
                if check {
                    println!("{shown}");
                    status = status.max(1);
                } else if let Err(e) = std::fs::write(&path, out) {
                    eprintln!("tarn fmt: {shown}: {e}");
                    status = 2;
                }
            }
            Err(errors) => {
                let mut map = SourceMap::new();
                // The parser used file 0; the map must agree.
                map.add(shown, text);
                eprint!("{}", diag::render_all(&errors, &map, use_color()));
                status = status.max(1);
            }
        }
    }
    ExitCode::from(status)
}

/// Checks each file as the root of a program. A module that several of the
/// files import is reported once.
/// Checks the program in `path` and prints its errors. The error value is
/// the exit status: 2 if the file cannot be read, 1 if it has errors.
fn load_program(command: &str, path: &Path, map: &mut SourceMap) -> Result<check::Checked, u8> {
    let checked = match check::check_file(map, path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("tarn {command}: {e}");
            return Err(2);
        }
    };
    let errors: Vec<_> = checked.diags.iter().filter(|d| d.is_error()).collect();
    if errors.is_empty() {
        return Ok(checked);
    }
    for (i, d) in errors.iter().enumerate() {
        if i > 0 {
            eprintln!();
        }
        eprint!("{}", d.render(map, use_color()));
    }
    let count = errors.len();
    eprintln!("\n{count} error{}", if count == 1 { "" } else { "s" });
    Err(1)
}

/// Ends the process with the status the program asked for. The operating
/// system keeps the low 8 bits.
fn exit_with(status: i64) -> ! {
    std::process::exit((status & 0xff) as i32)
}

fn cmd_run(args: &[String]) -> ExitCode {
    let Some(file) = args.first() else {
        eprintln!("tarn run: no file given");
        return ExitCode::from(2);
    };
    let mut map = SourceMap::new();
    let checked = match load_program("run", Path::new(file), &mut map) {
        Ok(c) => c,
        Err(status) => return ExitCode::from(status),
    };
    if checked.program.entry.is_none() {
        eprintln!("tarn run: {file} has no `main` function");
        return ExitCode::from(1);
    }
    let mut machine = interp::Interp::new(&checked.program, &map, args[1..].to_vec());
    let status = match machine.run_entry() {
        Ok(status) => status,
        Err(e) => {
            machine.flush();
            eprint!("{}", machine.report(&e));
            101
        }
    };
    exit_with(status)
}

fn cmd_test(args: &[String]) -> ExitCode {
    if args.is_empty() {
        eprintln!("tarn test: no files given");
        return ExitCode::from(2);
    }
    let files = match collect_files(args) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("tarn test: {e}");
            return ExitCode::from(2);
        }
    };
    let (mut passed, mut failed, mut broken) = (0, 0, 0);
    for path in files {
        let mut map = SourceMap::new();
        let checked = match load_program("test", &path, &mut map) {
            Ok(c) => c,
            Err(2) => return ExitCode::from(2),
            Err(_) => {
                broken += 1;
                continue;
            }
        };
        let mut machine = interp::Interp::new(&checked.program, &map, Vec::new());
        // Only the tests of the file itself, not those of what it imports.
        let tests = checked
            .program
            .tests
            .iter()
            .filter(|t| t.span.file == checked.root_file);
        for test in tests {
            let result = machine.run_fn(test.func, Vec::new());
            machine.flush();
            match result {
                Ok(_) => {
                    passed += 1;
                    println!("ok    {}: {}", path.display(), test.name);
                }
                Err(e) => {
                    failed += 1;
                    println!("FAIL  {}: {}", path.display(), test.name);
                    for line in e.message.lines() {
                        println!("      {line}");
                    }
                    println!("      at {}", machine.position(e.span));
                }
            }
        }
    }
    let total = passed + failed;
    println!(
        "\n{total} test{}: {passed} passed, {failed} failed",
        if total == 1 { "" } else { "s" }
    );
    if broken > 0 {
        println!(
            "{broken} file{} could not be checked",
            if broken == 1 { "" } else { "s" }
        );
    }
    ExitCode::from(if failed > 0 || broken > 0 { 1 } else { 0 })
}

fn cmd_check(args: &[String]) -> ExitCode {
    if args.is_empty() {
        eprintln!("tarn check: no files given");
        return ExitCode::from(2);
    }
    let files = match collect_files(args) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("tarn check: {e}");
            return ExitCode::from(2);
        }
    };
    // Every file is checked as the root of a program, with the modules it
    // imports. A file that another of the given files imports is a module
    // of that program, not a program of its own, and is not reported twice.
    struct Run {
        key: std::path::PathBuf,
        loaded: Vec<std::path::PathBuf>,
        errors: Vec<String>,
    }
    let canonical =
        |p: &std::path::Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let mut status = 0;
    let mut runs = Vec::new();
    for path in files {
        let mut map = SourceMap::new();
        let checked = match check::check_file(&mut map, &path) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("tarn check: {e}");
                status = 2;
                continue;
            }
        };
        let key = canonical(&path);
        let loaded = (0..map.len())
            .map(|i| {
                canonical(std::path::Path::new(
                    &map.file(tarn::source::FileId(i as u32)).path,
                ))
            })
            .filter(|p| *p != key)
            .collect();
        let errors = checked
            .diags
            .iter()
            .filter(|d| d.is_error())
            .map(|d| d.render(&map, use_color()))
            .collect();
        runs.push(Run {
            key,
            loaded,
            errors,
        });
    }
    let imported = |r: &Run| {
        runs.iter()
            .any(|other| other.key != r.key && other.loaded.contains(&r.key))
    };
    let mut covered: Vec<&std::path::PathBuf> = Vec::new();
    let mut roots: Vec<&Run> = Vec::new();
    for r in runs.iter().filter(|r| !imported(r)) {
        covered.extend(&r.loaded);
        roots.push(r);
    }
    // Files that only import each other have no root among them: the first
    // of each such group stands in for it.
    for r in &runs {
        if imported(r) && !covered.contains(&&r.key) {
            covered.push(&r.key);
            covered.extend(&r.loaded);
            roots.push(r);
        }
    }
    let mut seen = std::collections::HashSet::new();
    let mut count = 0;
    for text in roots.iter().flat_map(|r| &r.errors) {
        if seen.insert(text) {
            if count > 0 {
                eprintln!();
            }
            eprint!("{text}");
            count += 1;
        }
    }
    if count > 0 {
        eprintln!("\n{count} error{}", if count == 1 { "" } else { "s" });
        status = status.max(1);
    }
    ExitCode::from(status)
}
