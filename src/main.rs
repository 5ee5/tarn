//! The `tarn` command-line tool.

use std::ffi::OsString;
use std::io::{IsTerminal, Read};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use tarn::check;
use tarn::diag;
use tarn::fmt;
use tarn::interp;
use tarn::native;
use tarn::source::SourceMap;

const USAGE: &str = "\
Tarn 0.1

usage:
  tarn fmt   [--check] PATH...   rewrite files in the standard style
                                 (PATH may be a directory, or - for standard input)
  tarn check PATH...             report syntax and type errors without running
                                 (each file is a program; a directory is searched)
  tarn run   [--native] FILE [ARGS...]
                                 run a program: with the interpreter, or
                                 compiled to machine code
  tarn build [--target linux|aetheros] FILE [-o OUT]
                                 compile a program to a statically linked
                                 x86-64 executable file; for AetherOS also
                                 --aetheros DIR (its sources; else
                                 TARN_AETHEROS, else ../aetheros) and
                                 --memory MIB (heap and stack, 64 if not given)
  tarn test  [--native] PATH...  run the `test` blocks of files and directories
  tarn repl                      interactive session
  tarn lsp                       language server for editors, on standard
                                 input and output
";

fn main() -> ExitCode {
    // Commands that run a program need a stack as deep as its recursion.
    let command = std::env::args_os().nth(1);
    let runs = matches!(
        command.as_deref().and_then(|c| c.to_str()),
        Some("run" | "test" | "repl")
    );
    if runs {
        tarn::stack::with_stack(tarn::stack::RUN_STACK_BYTES, run)
    } else {
        tarn::stack::with_deep_stack(run)
    }
}

fn run() -> ExitCode {
    let all: Vec<OsString> = std::env::args_os().skip(1).collect();
    // What a program is given when it is run is bytes, as every string of
    // Tarn is, and reaches it as it is. Everything else is read here.
    let own = if all.first().is_some_and(|c| c == "run") {
        let file = if all.get(1).is_some_and(|a| a == "--native") {
            2
        } else {
            1
        };
        all.len().min(file + 1)
    } else {
        all.len()
    };
    let (own, passed) = all.split_at(own);
    let mut args: Vec<String> = Vec::new();
    for arg in own {
        match arg.to_str() {
            Some(arg) => args.push(arg.to_string()),
            None => {
                eprintln!("tarn: `{}` is not UTF-8", arg.to_string_lossy());
                return ExitCode::from(2);
            }
        }
    }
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
        "run" => cmd_run(rest, passed),
        "test" => cmd_test(rest),
        "repl" => cmd_repl(rest),
        "build" => cmd_build(rest),
        "lsp" => cmd_lsp(rest),
        other => {
            eprintln!("tarn: unknown command `{other}`\n");
            eprint!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

/// `tarn lsp`: serves an editor until it says `exit`.
fn cmd_lsp(args: &[String]) -> ExitCode {
    // Editors pass `--stdio` to say what is the only way anyway.
    if let Some(other) = args.iter().find(|a| *a != "--stdio") {
        eprintln!("tarn lsp: unknown option `{other}`");
        return ExitCode::from(2);
    }
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    match tarn::lsp::serve(&mut stdin.lock(), &mut stdout.lock()) {
        Ok(status) => ExitCode::from(status),
        Err(e) => {
            eprintln!("tarn lsp: {e}");
            ExitCode::from(1)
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

/// A place for an executable file that is run once and removed.
fn scratch_file() -> PathBuf {
    std::env::temp_dir().join(format!("tarn-run-{}", std::process::id()))
}

/// Compiles the program in `file` to the executable `out`. The error value
/// is the exit status.
fn build_program(
    command: &str,
    file: &str,
    mode: native::Mode,
    target: &native::Target,
    out: &Path,
) -> Result<(), u8> {
    let mut map = SourceMap::new();
    let checked = load_program(command, Path::new(file), &mut map)?;
    if mode == native::Mode::Program && checked.program.entry.is_none() {
        eprintln!("tarn {command}: {file} has no `main` function");
        return Err(1);
    }
    native::build(&checked.program, &map, checked.root_file, mode, target, out).map_err(|e| {
        eprintln!("tarn {command}: {e}");
        1
    })
}

/// Where the AetherOS sources are: as the option says, or the environment,
/// or a checkout next to the current directory.
fn aetheros_sources(option: Option<PathBuf>) -> Result<PathBuf, String> {
    if let Some(dir) = option {
        return Ok(dir);
    }
    if let Some(dir) = std::env::var_os("TARN_AETHEROS").filter(|d| !d.is_empty()) {
        return Ok(PathBuf::from(dir));
    }
    let beside = PathBuf::from("../aetheros");
    if beside.join("user/libc/src/crt0.asm").is_file() {
        return Ok(beside);
    }
    Err(
        "the AetherOS target needs the AetherOS sources, whose C library programs are linked with\n  \
         help: pass `--aetheros DIR`, or set TARN_AETHEROS to the directory of the checkout"
            .to_string(),
    )
}

fn cmd_build(args: &[String]) -> ExitCode {
    let (mut file, mut out) = (None, None);
    let (mut target, mut sources, mut memory) = (None, None, None);
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        // An option's value: the next argument, or an error.
        let mut value = |what: &str| match rest.next() {
            Some(value) => Ok(value.clone()),
            None => {
                eprintln!("tarn build: `{arg}` needs {what}");
                Err(ExitCode::from(2))
            }
        };
        match arg.as_str() {
            "-o" => match value("a file name") {
                Ok(path) => out = Some(PathBuf::from(path)),
                Err(status) => return status,
            },
            "--target" => match value("a target: `linux` or `aetheros`") {
                Ok(name) => target = Some(name),
                Err(status) => return status,
            },
            "--aetheros" => match value("the directory of the AetherOS sources") {
                Ok(dir) => sources = Some(PathBuf::from(dir)),
                Err(status) => return status,
            },
            "--memory" => match value("a number of MiB") {
                Ok(amount) => memory = Some(amount),
                Err(status) => return status,
            },
            option if option.starts_with("--") => {
                eprintln!("tarn build: unknown option `{option}`");
                return ExitCode::from(2);
            }
            _ if file.is_none() => file = Some(arg),
            _ => {
                eprintln!("tarn build: one file at a time; `{arg}` is one too many");
                return ExitCode::from(2);
            }
        }
    }
    let Some(file) = file else {
        eprintln!("tarn build: no file given");
        return ExitCode::from(2);
    };
    let target = match target.as_deref() {
        None | Some("linux") => {
            if sources.is_some() || memory.is_some() {
                eprintln!(
                    "tarn build: `--aetheros` and `--memory` go with `--target aetheros` only"
                );
                return ExitCode::from(2);
            }
            native::Target::Linux
        }
        Some("aetheros") => {
            let memory = match memory.as_deref() {
                None => native::AETHEROS_MEMORY,
                Some(text) => match text.parse::<usize>() {
                    Ok(n) if native::AETHEROS_MEMORY_RANGE.contains(&n) => n,
                    _ => {
                        eprintln!(
                            "tarn build: `--memory` takes a number of MiB from {} to {}, not `{text}`",
                            native::AETHEROS_MEMORY_RANGE.start(),
                            native::AETHEROS_MEMORY_RANGE.end()
                        );
                        return ExitCode::from(2);
                    }
                },
            };
            match aetheros_sources(sources) {
                Ok(sources) => native::Target::AetherOs { sources, memory },
                Err(e) => {
                    eprintln!("tarn build: {e}");
                    return ExitCode::from(2);
                }
            }
        }
        Some(other) => {
            eprintln!("tarn build: unknown target `{other}`; there are `linux` and `aetheros`");
            return ExitCode::from(2);
        }
    };
    // `tools/wc.tarn` becomes `wc` in the current directory.
    let out = out.unwrap_or_else(|| {
        PathBuf::from(Path::new(file).file_stem().unwrap_or("program".as_ref()))
    });
    if out.as_path() == Path::new(file) {
        eprintln!("tarn build: the output would replace {file}; name another with `-o`");
        return ExitCode::from(2);
    }
    match build_program("build", file, native::Mode::Program, &target, &out) {
        Ok(()) => ExitCode::SUCCESS,
        Err(status) => ExitCode::from(status),
    }
}

/// The exit status of a finished process; killed by a signal counts as
/// 128 + the signal, as shells report it.
fn status_of(status: std::process::ExitStatus) -> u8 {
    use std::os::unix::process::ExitStatusExt;
    match status.code() {
        Some(code) => code as u8,
        None => (128 + status.signal().unwrap_or(0)) as u8,
    }
}

/// A compiled program that `tarn` is about to start, made to end when
/// `tarn` does. It is a process of its own, and left alone it runs on after
/// `tarn run --native` is killed, where an interpreted program ends with
/// its interpreter. The kernel is asked to kill it when its parent goes
/// (`PR_SET_PDEATHSIG`). If the parent went before that was asked, the
/// child finds another parent above it and does not start.
fn program(exe: &Path) -> std::process::Command {
    use std::os::unix::process::CommandExt;
    const GETPPID: usize = 110;
    const PRCTL: usize = 157;
    const PR_SET_PDEATHSIG: usize = 1;
    const SIGKILL: usize = 9;
    const ESRCH: i32 = 3;

    // SAFETY: neither call takes a pointer or changes memory.
    let system_call = |nr, a, b| unsafe { system_call(nr, a, b, 0, 0) };
    let parent = std::process::id();
    let mut command = std::process::Command::new(exe);
    // SAFETY: what runs between `fork` and `exec` is two system calls; it
    // allocates nothing and takes no lock.
    unsafe {
        command.pre_exec(move || {
            let asked = system_call(PRCTL, PR_SET_PDEATHSIG, SIGKILL);
            if asked < 0 {
                return Err(std::io::Error::from_raw_os_error(-asked as i32));
            }
            if system_call(GETPPID, 0, 0) as u32 != parent {
                return Err(std::io::Error::from_raw_os_error(ESRCH));
            }
            Ok(())
        });
    }
    command
}

/// A system call of Linux on x86-64.
///
/// # Safety
/// The arguments must be valid for the call.
unsafe fn system_call(nr: usize, a: usize, b: usize, c: usize, d: usize) -> isize {
    let ret: isize;
    unsafe {
        std::arch::asm!(
            "syscall",
            inlateout("rax") nr as isize => ret,
            in("rdi") a,
            in("rsi") b,
            in("rdx") c,
            in("r10") d,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    ret
}

/// Lets a write to a pipe that nobody reads end this process, as it ends a
/// compiled program (`prog | head -1`). Rust starts every program with that
/// signal ignored, and an interpreted program would run on to its end,
/// writing to nobody.
fn end_with_a_closed_pipe() {
    const RT_SIGACTION: usize = 13;
    const SIGPIPE: usize = 13;
    // The kernel's `sigaction`: handler (0 is the default), flags,
    // restorer, and a mask of 64 signals.
    let default = [0usize; 4];
    // SAFETY: the kernel reads the four words and writes nothing.
    unsafe {
        system_call(RT_SIGACTION, SIGPIPE, default.as_ptr() as usize, 0, 8);
    }
}

fn run_native(file: &str, args: &[OsString]) -> ExitCode {
    let exe = scratch_file();
    if let Err(status) = build_program(
        "run",
        file,
        native::Mode::Program,
        &native::Target::Linux,
        &exe,
    ) {
        return ExitCode::from(status);
    }
    // The file can go as soon as the program runs: then a `tarn` that is
    // killed leaves nothing behind.
    let child = program(&exe).args(args).spawn();
    let _ = std::fs::remove_file(&exe);
    let status = child.and_then(|mut child| child.wait());
    match status {
        Ok(status) => ExitCode::from(status_of(status)),
        Err(e) => {
            eprintln!("tarn run: cannot start the compiled program: {e}");
            ExitCode::from(1)
        }
    }
}

/// `args` end with the file; `passed` are the arguments of the program.
fn cmd_run(args: &[String], passed: &[OsString]) -> ExitCode {
    use std::os::unix::ffi::OsStrExt;
    let native = args.first().is_some_and(|a| a == "--native");
    let args = if native { &args[1..] } else { args };
    let Some(file) = args.first() else {
        eprintln!("tarn run: no file given");
        return ExitCode::from(2);
    };
    if native {
        return run_native(file, passed);
    }
    let mut map = SourceMap::new();
    let checked = match load_program("run", Path::new(file), &mut map) {
        Ok(c) => c,
        Err(status) => return ExitCode::from(status),
    };
    if checked.program.entry.is_none() {
        eprintln!("tarn run: {file} has no `main` function");
        return ExitCode::from(1);
    }
    let passed = passed.iter().map(|a| a.as_bytes().to_vec()).collect();
    let mut machine = interp::Interp::new(&checked.program, &map, passed);
    end_with_a_closed_pipe();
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

/// Runs the tests of one file as machine code: each in a process of its
/// own, since a failing test ends the process. Returns what happened to
/// each test: its failure message and position, if it failed.
fn native_tests(
    path: &Path,
    checked: &check::Checked,
    map: &SourceMap,
) -> Result<Vec<Option<(String, String)>>, String> {
    use std::io::Write;
    let count = checked
        .program
        .tests
        .iter()
        .filter(|t| t.span.file == checked.root_file)
        .count();
    if count == 0 {
        return Ok(Vec::new());
    }
    let exe = scratch_file();
    native::build(
        &checked.program,
        map,
        checked.root_file,
        native::Mode::Tests,
        &native::Target::Linux,
        &exe,
    )?;
    let mut results = Vec::new();
    for index in 0..count {
        let output = program(&exe).arg(index.to_string()).output();
        let output = match output {
            Ok(o) => o,
            Err(e) => {
                let _ = std::fs::remove_file(&exe);
                return Err(format!(
                    "cannot start the compiled tests of {}: {e}",
                    path.display()
                ));
            }
        };
        let mut stdout = std::io::stdout();
        let _ = stdout.write_all(&output.stdout);
        let _ = stdout.flush();
        if output.status.success() {
            // With `TARN_LEAKS=1` the test says how many objects it left.
            let text = String::from_utf8_lossy(&output.stderr);
            let mut left = None;
            for line in text.lines() {
                match line.strip_prefix("TARN_LEAKS: ") {
                    Some(rest) if rest.starts_with("0 ") => {}
                    Some(rest) => left = Some(rest.to_string()),
                    None => eprintln!("{line}"),
                }
            }
            results.push(left.map(|rest| {
                (
                    format!("the test passed, but leaked: {rest}"),
                    String::new(),
                )
            }));
            continue;
        }
        // The failure is the last thing the test wrote:
        // `runtime error: MESSAGE`, then `  at POSITION`.
        let text = String::from_utf8_lossy(&output.stderr).into_owned();
        let (before, report) = match text.rfind("runtime error: ") {
            Some(i) => (&text[..i], &text[i + "runtime error: ".len()..]),
            None => (text.as_str(), ""),
        };
        eprint!("{before}");
        let report = report.trim_end_matches('\n');
        let failure = match report.rsplit_once("\n  at ") {
            Some((message, position)) => (message.to_string(), position.to_string()),
            None if report.is_empty() => (
                format!("the test ended with status {}", status_of(output.status)),
                String::new(),
            ),
            None => (report.to_string(), String::new()),
        };
        results.push(Some(failure));
    }
    let _ = std::fs::remove_file(&exe);
    Ok(results)
}

fn cmd_test(args: &[String]) -> ExitCode {
    let native = args.first().is_some_and(|a| a == "--native");
    let args = if native { &args[1..] } else { args };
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
        // Only the tests of the file itself, not those of what it imports.
        let tests = checked
            .program
            .tests
            .iter()
            .filter(|t| t.span.file == checked.root_file);
        if native {
            let results = match native_tests(&path, &checked, &map) {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("tarn test: {e}");
                    broken += 1;
                    continue;
                }
            };
            for (test, result) in tests.zip(results) {
                match result {
                    None => {
                        passed += 1;
                        println!("ok    {}: {}", path.display(), test.name);
                    }
                    Some((message, position)) => {
                        failed += 1;
                        println!("FAIL  {}: {}", path.display(), test.name);
                        for line in message.lines() {
                            println!("      {line}");
                        }
                        if !position.is_empty() {
                            println!("      at {position}");
                        }
                    }
                }
            }
            continue;
        }
        let mut machine = interp::Interp::new(&checked.program, &map, Vec::new());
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

fn cmd_repl(args: &[String]) -> ExitCode {
    use std::io::{BufRead, Write};
    // Prompts are for people: a session fed from a file or a pipe prints
    // only what the inputs produce.
    let interactive = std::io::stdin().is_terminal();
    let mut session = tarn::repl::Repl::new(args.to_vec(), use_color());
    if interactive {
        println!("Tarn 0.1. :help for help, :quit to leave.");
    }
    let mut input = String::new();
    loop {
        if interactive {
            print!("{}", if input.is_empty() { "tarn> " } else { "  ... " });
            let _ = std::io::stdout().flush();
        }
        let mut line = String::new();
        // The lock is taken for one line only: the program may read
        // standard input itself.
        let read = std::io::stdin().lock().read_line(&mut line);
        let at_end = !matches!(read, Ok(n) if n > 0);
        let blank = line.trim().is_empty();
        // A command is a line of its own; it also ends an unfinished input.
        if line.starts_with(':') && !input.is_empty() {
            let reply = session.eval(&input);
            input.clear();
            print!("{}", reply.out);
            let _ = std::io::stdout().flush();
            eprint!("{}", reply.err);
        }
        input += &line;
        // An input continues while it is unfinished; an empty line or the
        // end of input ends it regardless.
        if !at_end && !blank && tarn::repl::Repl::wants_more(&input) {
            continue;
        }
        let reply = session.eval(&input);
        input.clear();
        print!("{}", reply.out);
        let _ = std::io::stdout().flush();
        eprint!("{}", reply.err);
        if reply.quit || at_end {
            break;
        }
    }
    if interactive {
        println!();
    }
    ExitCode::SUCCESS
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
