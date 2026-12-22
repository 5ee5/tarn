//! The `tarn` command-line tool.

use std::io::{IsTerminal, Read};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use tarn::diag;
use tarn::fmt;
use tarn::parser;
use tarn::source::SourceMap;

const USAGE: &str = "\
Tarn 0.1

usage:
  tarn fmt   [--check] PATH...   rewrite files in the standard style
                                 (PATH may be a directory, or - for standard input)
  tarn check PATH...             report errors without running

not available yet: run, build, test, repl, lsp
";

fn main() -> ExitCode {
    tarn::stack::with_deep_stack(run)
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
        "run" | "build" | "test" | "repl" | "lsp" => {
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

/// For now this checks syntax only; the type checker arrives in phase 3.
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
    let mut map = SourceMap::new();
    let mut all = Vec::new();
    let mut status = 0;
    for path in files {
        let shown = path.display().to_string();
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("tarn check: {shown}: {e}");
                status = 2;
                continue;
            }
        };
        let file = map.add(shown, text.clone());
        all.extend(parser::parse(file, &text).errors);
    }
    if !all.is_empty() {
        eprint!("{}", diag::render_all(&all, &map, use_color()));
        let n = all.len();
        eprintln!("\n{n} error{}", if n == 1 { "" } else { "s" });
        status = status.max(1);
    }
    ExitCode::from(status)
}
