//! Tests of the `tarn` binary itself: exit codes, what goes to which stream,
//! and what happens to the files.

#[path = "support/skip.rs"]
mod skip;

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

/// Generic recursion with a growing type (SPEC 5.7) has no machine code,
/// so no command may accept it: not `check`, not the interpreter, which
/// could run it, and not `build`, which used to work on it until the
/// memory was gone.
#[test]
fn endless_generic_recursion_is_refused_by_every_command() {
    let dir = scratch("endless");
    let file = dir.join("grow.tarn");
    std::fs::write(
        &file,
        "fn grow[T](n: Int, x: T) -> Int => if n == 0 { 0 } else { grow(n - 1, (x, x)) }\nfn main(w: World) { w.out.print(\"{grow(3, 1)}\") }\n",
    )
    .unwrap();
    let path = file.to_str().unwrap();
    let out_file = dir.join("grow");
    let mut reports = Vec::new();
    for command in [
        vec!["check", path],
        vec!["run", path],
        vec!["run", "--native", path],
        vec!["build", path, "-o", out_file.to_str().unwrap()],
        vec!["test", path],
        vec!["test", "--native", path],
    ] {
        let out = tarn(&command);
        assert_eq!(out.status.code(), Some(1), "{command:?}");
        // `test` writes its summary there, the others nothing.
        if command[0] != "test" {
            assert_eq!(text(&out.stdout), "", "{command:?}");
        }
        let err = text(&out.stderr);
        assert!(
            err.contains("error: `grow` calls itself with a type that grows every time")
                && err.contains("grow.tarn:1:59")
                && err.contains("`grow[T]` needs `grow[(T, T)]`"),
            "{command:?}:\n{err}"
        );
        reports.push(err);
    }
    assert!(!out_file.exists());
    // The same report from all of them.
    assert!(reports.iter().all(|r| *r == reports[0]), "{reports:#?}");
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

#[test]
fn build_takes_a_target_and_says_what_does_not_fit_it() {
    let dir = scratch("build-target");
    let file = dir.join("hi.tarn");
    std::fs::write(&file, TIDY).expect("write");
    let file = file.to_str().expect("a UTF-8 path");

    // Linux is the target when none is named, and can be named.
    for (name, extra) in [("plain", &[][..]), ("named", &["--target", "linux"][..])] {
        let exe = dir.join(name);
        let mut args = vec!["build"];
        args.extend(extra);
        args.extend([file, "-o", exe.to_str().expect("a UTF-8 path")]);
        let built = tarn(&args);
        assert_eq!(built.status.code(), Some(0), "{}", text(&built.stderr));
        let ran = Command::new(&exe).output().expect("run the program");
        assert_eq!(text(&ran.stdout), "hi\n");
    }

    let wrong: [(&[&str], &str); 8] = [
        (
            &["build", "--target", "plan9", file],
            "tarn build: unknown target `plan9`; there are `linux` and `aetheros`\n",
        ),
        (
            &["build", file, "--target"],
            "tarn build: `--target` needs a target: `linux` or `aetheros`\n",
        ),
        (
            &["build", "--memory", "32", file],
            "tarn build: `--aetheros` and `--memory` go with `--target aetheros` only\n",
        ),
        (
            &["build", "--target", "linux", "--aetheros", ".", file],
            "tarn build: `--aetheros` and `--memory` go with `--target aetheros` only\n",
        ),
        (
            &["build", "--target", "aetheros", "--memory", "4", file],
            "tarn build: `--memory` takes a number of MiB from 8 to 1024, not `4`\n",
        ),
        (
            &["build", "--target", "aetheros", "--memory", "lots", file],
            "tarn build: `--memory` takes a number of MiB from 8 to 1024, not `lots`\n",
        ),
        (
            &["build", "--frobnicate", file],
            "tarn build: unknown option `--frobnicate`\n",
        ),
        (
            &["build", file, "-o"],
            "tarn build: `-o` needs a file name\n",
        ),
    ];
    for (args, message) in wrong {
        let out = tarn(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert_eq!(text(&out.stderr), message, "{args:?}");
        assert!(out.stdout.is_empty(), "{args:?}");
    }

    // The AetherOS target needs that system's sources. A directory that
    // does not hold them is no help, and neither is none at all.
    let exe = dir.join("for-aetheros");
    let exe = exe.to_str().expect("a UTF-8 path");
    let empty = dir.join("empty");
    std::fs::create_dir_all(empty.join("inner")).expect("create directories");
    let out = tarn(&[
        "build",
        "--target",
        "aetheros",
        "--aetheros",
        empty.to_str().expect("a UTF-8 path"),
        file,
        "-o",
        exe,
    ]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        text(&out.stderr),
        format!(
            "tarn build: {} does not hold the AetherOS sources: there is no user/libc/src/crt0.asm in it\n",
            empty.display()
        )
    );
    let out = Command::new(env!("CARGO_BIN_EXE_tarn"))
        .args(["build", "--target", "aetheros", file, "-o", exe])
        .current_dir(empty.join("inner"))
        .env_remove("TARN_AETHEROS")
        .output()
        .expect("run tarn");
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        text(&out.stderr),
        "tarn build: the AetherOS target needs the AetherOS sources, whose C library programs are linked with\n  \
         help: pass `--aetheros DIR`, or set TARN_AETHEROS to the directory of the checkout\n"
    );
    assert!(!std::path::Path::new(exe).exists());
}

/// A program built for AetherOS is what that system's loader takes: a
/// static executable at a fixed address that brings its memory with it.
/// (`tests/aetheros.rs` boots such programs.)
#[test]
fn a_program_for_aetheros_is_a_static_executable_with_its_memory() {
    let sources = match std::env::var_os("TARN_AETHEROS").filter(|d| !d.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from("../aetheros"),
    };
    let tools = ["gcc", "nasm", "ar", "ld"].iter().all(|tool| {
        std::env::var_os("PATH")
            .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(tool).is_file()))
    });
    if !sources.join("user/libc/src/crt0.asm").is_file() || !tools {
        skip::skip(
            "cli",
            "a_program_for_aetheros_is_a_static_executable_with_its_memory",
            "the AetherOS sources (TARN_AETHEROS, or ../aetheros), `gcc`, `nasm`, `ar` and `ld`",
        );
        return;
    }
    let dir = scratch("build-aetheros");
    let file = dir.join("hi.tarn");
    std::fs::write(&file, TIDY).expect("write");
    let word = |bytes: &[u8], at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
    let half = |bytes: &[u8], at: usize| u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap());
    for memory in [8u64, 64] {
        let exe = dir.join(format!("hi-{memory}"));
        let mut command = Command::new(env!("CARGO_BIN_EXE_tarn"));
        command.args(["build", "--target", "aetheros", "--aetheros"]);
        command.arg(&sources).arg(&file).arg("-o").arg(&exe);
        if memory != 64 {
            command.args(["--memory", &memory.to_string()]);
        }
        let built = command.output().expect("run tarn");
        assert_eq!(built.status.code(), Some(0), "{}", text(&built.stderr));
        let elf = std::fs::read(&exe).expect("read the program");
        assert_eq!(
            &elf[..6],
            b"\x7fELF\x02\x01",
            "a 64-bit little-endian ELF file"
        );
        assert_eq!(half(&elf, 16), 2, "ET_EXEC");
        assert_eq!(half(&elf, 18), 62, "x86-64");
        assert!(elf.len() < 4 << 20, "the system loads at most 4 MiB");
        // The program headers: nothing but what the loader maps and notes it
        // skips, all above the first page, and the memory asked for.
        let (table, size, count) = (
            word(&elf, 32) as usize,
            half(&elf, 54) as usize,
            half(&elf, 56),
        );
        let (mut memory_size, mut entry_is_code) = (0, false);
        let entry = word(&elf, 24);
        for i in 0..count as usize {
            let at = table + i * size;
            let kind = u32::from_le_bytes(elf[at..at + 4].try_into().unwrap());
            let flags = u32::from_le_bytes(elf[at + 4..at + 8].try_into().unwrap());
            assert_ne!(kind, 3, "no interpreter: the program is static");
            assert_ne!(kind, 2, "nothing dynamic");
            if kind != 1 {
                continue;
            }
            let (address, in_memory) = (word(&elf, at + 16), word(&elf, at + 40));
            assert!(address >= 4096);
            memory_size += in_memory;
            if flags & 1 != 0 && (address..address + in_memory).contains(&entry) {
                entry_is_code = true;
                assert_eq!(address, 0x400000, "code is where AetherOS programs have it");
            }
        }
        assert!(entry_is_code, "the entry point lies in code");
        assert!(memory_size >= memory << 20, "{memory} MiB of memory");
        assert!(memory_size < (memory + 1) << 20, "and little else");
    }
}

/// What `without_openat2_a_restricted_file_system_does_nothing` runs.
const REFUSED: &str = r#"fn main(w: World) -> Result[(), Str] {
  let dir = w.env.get("TARN_SCRATCH").ok_or("TARN_SCRATCH is not set")?
  let jail = w.fs.sub("{dir}/jail")
  w.out.print("read: {str(jail.read("plain.txt"))}")
  w.out.print("write: {str(jail.write("new.txt", "x"))} {str(jail.write("", "x"))}")
  w.out.print("append: {str(jail.append("plain.txt", "x"))}")
  w.out.print("list: {str(jail.list(""))}")
  w.out.print("make_dir: {str(jail.make_dir("d"))} {str(jail.make_dir(""))}")
  w.out.print("remove: {str(jail.remove("plain.txt"))} {str(jail.remove(""))}")
  w.out.print("exists: {jail.exists("plain.txt")} {jail.is_dir("")}")
  w.out.print("sub: {str(jail.sub("a").read("x"))} {str(jail.read_only().read("plain.txt"))}")
  w.out.print("not restricted: {str(w.fs.read("{dir}/jail/plain.txt"))}")
  Ok(())
}
"#;

/// Makes the `openat2` system call fail with `error` in this process and
/// in every program it starts, as on a Linux before 5.6 (`ENOSYS`) or under
/// a filter that does not know the call (`EPERM`). For a child process,
/// between `fork` and `exec`.
fn refuse_openat2(error: u32) -> std::io::Result<()> {
    #[repr(C)]
    struct Instruction {
        code: u16,
        jump_true: u8,
        jump_false: u8,
        k: u32,
    }
    #[repr(C)]
    struct Program {
        len: u16,
        filter: *const Instruction,
    }
    unsafe extern "C" {
        fn prctl(option: i32, ...) -> i32;
    }
    const PR_SET_SECCOMP: i32 = 22;
    const PR_SET_NO_NEW_PRIVS: i32 = 38;
    const SECCOMP_MODE_FILTER: usize = 2;
    const SECCOMP_RET_ERRNO: u32 = 0x0005_0000;
    const SECCOMP_RET_ALLOW: u32 = 0x7fff_0000;
    let filter = [
        // Load the number of the system call.
        Instruction {
            code: 0x20,
            jump_true: 0,
            jump_false: 0,
            k: 0,
        },
        // openat2 goes on to the next instruction, the rest skip it.
        Instruction {
            code: 0x15,
            jump_true: 0,
            jump_false: 1,
            k: 437,
        },
        Instruction {
            code: 0x06,
            jump_true: 0,
            jump_false: 0,
            k: SECCOMP_RET_ERRNO | error,
        },
        Instruction {
            code: 0x06,
            jump_true: 0,
            jump_false: 0,
            k: SECCOMP_RET_ALLOW,
        },
    ];
    let program = Program {
        len: filter.len() as u16,
        filter: filter.as_ptr(),
    };
    // SAFETY: the kernel copies the program before the call returns.
    let failed = unsafe {
        prctl(PR_SET_NO_NEW_PRIVS, 1usize, 0usize, 0usize, 0usize) != 0
            || prctl(
                PR_SET_SECCOMP,
                SECCOMP_MODE_FILTER,
                &program as *const Program,
            ) != 0
    };
    if failed {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// `Fs.sub` stands on `openat2`, and where the system does not have it,
/// nothing weaker is tried instead (SPEC 14.6): every operation of a
/// restricted file system fails and says why, also the ones that are
/// answered without looking anything up, and nothing is read or changed.
/// The file system that is not restricted works as ever.
#[test]
fn without_openat2_a_restricted_file_system_does_nothing() {
    use std::os::unix::process::CommandExt;

    const EPERM: u32 = 1;
    const ENOSYS: u32 = 38;
    for (error, said) in [
        (ENOSYS, "not supported by this system"),
        (EPERM, "operation not permitted"),
    ] {
        for backend in [&["run"][..], &["run", "--native"]] {
            let dir = scratch(&format!("refused-{error}-{}", backend.len()));
            let program = dir.join("refused.tarn");
            std::fs::write(&program, REFUSED).unwrap();
            let jail = dir.join("jail");
            std::fs::create_dir_all(jail.join("a")).unwrap();
            std::fs::write(jail.join("plain.txt"), "plain").unwrap();

            let mut command = Command::new(env!("CARGO_BIN_EXE_tarn"));
            command
                .args(backend)
                .arg(&program)
                .env("TARN_SCRATCH", &dir);
            // SAFETY: between `fork` and `exec` this makes two system calls
            // and touches no memory but its own.
            unsafe {
                command.pre_exec(move || refuse_openat2(error));
            }
            let output = command
                .output()
                .expect("run tarn with a system call filter");

            assert_eq!(text(&output.stderr), "", "{backend:?}");
            let no = |path: &str| format!("Err(\"{path}: {said}\")");
            assert_eq!(
                text(&output.stdout),
                format!(
                    "read: {}\nwrite: {} {}\nappend: {}\nlist: {}\nmake_dir: {} {}\n\
                     remove: {} {}\nexists: false false\nsub: {} {}\n\
                     not restricted: Ok(\"plain\")\n",
                    no("plain.txt"),
                    no("new.txt"),
                    no(""),
                    no("plain.txt"),
                    no(""),
                    no("d"),
                    no(""),
                    no("plain.txt"),
                    no(""),
                    no("x"),
                    no("plain.txt"),
                ),
                "{backend:?}"
            );
            let mut names: Vec<String> = std::fs::read_dir(&jail)
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            assert_eq!(names, ["a", "plain.txt"], "{backend:?}");
            assert_eq!(
                std::fs::read_to_string(jail.join("plain.txt")).unwrap(),
                "plain"
            );
        }
    }
}

/// What `links_that_stay_inside_work_while_files_are_renamed` runs.
const BUSY: &str = r#"fn main(w: World) -> Result[(), Str] {
  let dir = w.env.get("TARN_SCRATCH").ok_or("TARN_SCRATCH is not set")?
  let jail = w.fs.sub("{dir}/jail")
  var read = 0
  var there = 0
  var listed = 0
  var failed = ""
  for _ in 0..200 {
    match jail.read("far") {
      Ok(_) => {
        read += 1
      }
      Err(e) => {
        failed = e
      }
    }
    if jail.exists("far") {
      there += 1
    }
    match jail.list("far_dir") {
      Ok(_) => {
        listed += 1
      }
      Err(e) => {
        failed = e
      }
    }
  }
  w.out.print("read {read}, there {there}, listed {listed}, failed: {failed}")
  Ok(())
}
"#;

/// A link that stays in the directory may be written with `..` (SPEC 14.6).
/// The system can only follow such a link beneath a directory if no file
/// was renamed meanwhile, anywhere on the machine, and gives up if one was;
/// the lookup is then tried again (`src/beneath.rs`). Here other threads do
/// nothing but rename files in another directory, and every lookup through
/// a link with five hundred `..` in it must still succeed. (With the 128
/// tries of the first version, nine in ten of these lookups failed.)
#[test]
fn links_that_stay_inside_work_while_files_are_renamed() {
    use std::os::unix::fs::symlink;
    use std::sync::atomic::{AtomicBool, Ordering};

    for backend in [&["run"][..], &["run", "--native"]] {
        let dir = scratch(&format!("busy-{}", backend.len()));
        let program = dir.join("busy.tarn");
        std::fs::write(&program, BUSY).unwrap();
        let (jail, elsewhere) = (dir.join("jail"), dir.join("elsewhere"));
        std::fs::create_dir_all(jail.join("a")).unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::write(jail.join("plain.txt"), "plain").unwrap();
        symlink("a/../".repeat(500) + "plain.txt", jail.join("far")).unwrap();
        symlink("a/../".repeat(500) + "a", jail.join("far_dir")).unwrap();

        let stop = AtomicBool::new(false);
        let output = std::thread::scope(|scope| {
            for i in 0..4 {
                let (stop, elsewhere) = (&stop, &elsewhere);
                scope.spawn(move || {
                    let (a, b) = (
                        elsewhere.join(format!("a{i}")),
                        elsewhere.join(format!("b{i}")),
                    );
                    std::fs::write(&a, "").unwrap();
                    while !stop.load(Ordering::Relaxed) {
                        std::fs::rename(&a, &b).unwrap();
                        std::fs::rename(&b, &a).unwrap();
                    }
                });
            }
            let output = Command::new(env!("CARGO_BIN_EXE_tarn"))
                .args(backend)
                .arg(&program)
                .env("TARN_SCRATCH", &dir)
                .output()
                .expect("run tarn");
            stop.store(true, Ordering::Relaxed);
            output
        });

        assert_eq!(text(&output.stderr), "", "{backend:?}");
        assert_eq!(
            text(&output.stdout),
            "read 200, there 200, listed 200, failed: \n",
            "{backend:?}"
        );
    }
}

/// What `a_restricted_file_system_cannot_be_raced_out_of_its_directory`
/// runs: every operation of a file system made by `Fs.sub`, again and again,
/// on names that are being changed under it.
const RACED: &str = r#"fn main(w: World) -> Result[(), Str] {
  let dir = w.env.get("TARN_SCRATCH").ok_or("TARN_SCRATCH is not set")?
  let jail = w.fs.sub("{dir}/jail")
  var inside = 0
  var refused = 0
  var escaped = 0
  var followed = 0
  for _ in 0..4000 {
    for name in ["x", "d/f"] {
      match jail.read(name) {
        Ok(text) => {
          if text == "inside" {
            inside += 1
          } else {
            escaped += 1
          }
        }
        Err(_) => {
          refused += 1
        }
      }
      // The file system that is not restricted follows the links: the
      // names do lead out while this program runs.
      if w.fs.read("{dir}/jail/{name}") == Ok("secret") {
        followed += 1
      }
    }
    let _ = jail.write("w", "written")
    let _ = jail.append("w", "written")
    let _ = jail.write("d/new", "written")
    let _ = jail.append("d/log", "written")
    let _ = jail.make_dir("d/made")
    let _ = jail.remove("d/keep")
    if let Ok(names) = jail.list("d") {
      if names.contains("keep") {
        escaped += 1
      }
    }
    if jail.sub("d").read("f") == Ok("secret") {
      escaped += 1
    }
  }
  w.out.print("escaped {escaped}, inside {inside > 0}, refused {refused > 0}, followed {followed > 0}")
  Ok(())
}
"#;

/// `Fs.sub` does not look at a path and open it afterwards, so there is no
/// moment in between (SPEC 14.6). While a program works in its directory,
/// this test keeps replacing names in it: a file by a link to a file
/// outside, a directory by a link to a directory outside, and nothing by a
/// link to a name outside. Whatever the program meets, it reads nothing
/// from outside, and nothing outside is written, made or removed.
#[test]
fn a_restricted_file_system_cannot_be_raced_out_of_its_directory() {
    use std::os::unix::fs::symlink;
    use std::sync::atomic::{AtomicBool, Ordering};

    for backend in [&["run"][..], &["run", "--native"]] {
        let dir = scratch(&format!("race-{}", backend.len()));
        let program = dir.join("raced.tarn");
        std::fs::write(&program, RACED).unwrap();
        let (jail, out) = (dir.join("jail"), dir.join("out"));
        std::fs::create_dir_all(jail.join("d")).unwrap();
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(jail.join("x"), "inside").unwrap();
        std::fs::write(jail.join("d/f"), "inside").unwrap();
        std::fs::write(out.join("secret"), "secret").unwrap();
        std::fs::write(out.join("f"), "secret").unwrap();
        std::fs::write(out.join("keep"), "kept").unwrap();
        std::fs::write(out.join("target"), "untouched").unwrap();

        let stop = AtomicBool::new(false);
        let output = std::thread::scope(|scope| {
            scope.spawn(|| {
                let tmp = jail.join("tmp");
                while !stop.load(Ordering::Relaxed) {
                    // `x`: a link to the secret, then a file again. A rename
                    // puts the one in the place of the other in one step.
                    symlink("../out/secret", &tmp).unwrap();
                    std::fs::rename(&tmp, jail.join("x")).unwrap();
                    std::fs::write(&tmp, "inside").unwrap();
                    std::fs::rename(&tmp, jail.join("x")).unwrap();
                    // `d`: a link to the directory outside, then the
                    // directory again.
                    std::fs::rename(jail.join("d"), jail.join("d.real")).unwrap();
                    symlink("../out", jail.join("d")).unwrap();
                    std::thread::yield_now();
                    std::fs::remove_file(jail.join("d")).unwrap();
                    std::fs::rename(jail.join("d.real"), jail.join("d")).unwrap();
                    // `w`: a link to a file outside, then whatever the
                    // program writes there.
                    symlink("../out/target", &tmp).unwrap();
                    std::fs::rename(&tmp, jail.join("w")).unwrap();
                    std::thread::yield_now();
                    std::fs::remove_file(jail.join("w")).unwrap();
                }
            });
            let output = Command::new(env!("CARGO_BIN_EXE_tarn"))
                .args(backend)
                .arg(&program)
                .env("TARN_SCRATCH", &dir)
                .output()
                .expect("run tarn");
            stop.store(true, Ordering::Relaxed);
            output
        });

        assert_eq!(text(&output.stderr), "", "{backend:?}");
        assert_eq!(
            text(&output.stdout),
            "escaped 0, inside true, refused true, followed true\n",
            "{backend:?}"
        );
        let mut names: Vec<String> = std::fs::read_dir(&out)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(names, ["f", "keep", "secret", "target"], "{backend:?}");
        for (name, content) in [
            ("f", "secret"),
            ("keep", "kept"),
            ("secret", "secret"),
            ("target", "untouched"),
        ] {
            assert_eq!(
                std::fs::read_to_string(out.join(name)).unwrap(),
                content,
                "{name}, {backend:?}"
            );
        }
    }
}

/// A program run by `tarn run` ends when `tarn` is killed, on both
/// backends. The compiled one is a process of its own that would run on.
#[test]
fn a_program_ends_with_the_tarn_that_runs_it() {
    use std::io::{BufRead, BufReader, Read};
    use std::time::Duration;

    let dir = scratch("ends");
    let file = dir.join("waits.tarn");
    // It waits for input that never comes, so it is still there when
    // `tarn` is killed; and if it were left behind, it would end with this
    // test, which holds the other end.
    std::fs::write(
        &file,
        "fn main(w: World) {\n  w.out.print(\"started\")\n  w.input.read_all()\n}\n",
    )
    .unwrap();
    for native in [false, true] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_tarn"));
        command.arg("run");
        if native {
            command.arg("--native");
        }
        let mut tarn = command
            .arg(&file)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("run tarn");
        let input = tarn.stdin.take().unwrap();
        let mut output = BufReader::new(tarn.stdout.take().unwrap());
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        assert_eq!(line, "started\n", "native: {native}");
        // The executable goes once the program runs: `tarn` removes it
        // right after starting it, which may be a moment after the
        // program's first line.
        let exe = std::env::temp_dir().join(format!("tarn-run-{}", tarn.id()));
        let waited = std::time::Instant::now();
        while exe.exists() && waited.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!exe.exists(), "{} is still there", exe.display());

        tarn.kill().unwrap();
        tarn.wait().unwrap();
        // The output ends when nobody can write to it any more: when the
        // program is gone too.
        let (done, ended) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut rest = Vec::new();
            let _ = output.read_to_end(&mut rest);
            let _ = done.send(rest);
        });
        let rest = ended.recv_timeout(Duration::from_secs(20));
        drop(input);
        assert_eq!(
            rest.as_deref().map(text),
            Ok(String::new()),
            "the program outlived tarn (native: {native})"
        );
    }
}

/// The arguments of a program are bytes, as its strings are: one that is
/// not UTF-8 reaches it unchanged on both backends. An argument that `tarn`
/// reads itself has to be text.
#[test]
fn arguments_that_are_not_text_reach_the_program() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let dir = scratch("bytes");
    let file = dir.join("args.tarn");
    std::fs::write(
        &file,
        "fn main(w: World) {\n  for a in w.args {\n    w.out.print(\"{a.len()} {a}\")\n  }\n}\n",
    )
    .unwrap();
    let odd = OsStr::from_bytes(b"bad\xffname");
    for native in [false, true] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_tarn"));
        command.arg("run");
        if native {
            command.arg("--native");
        }
        let output = command.arg(&file).arg(odd).arg("two").output().unwrap();
        assert_eq!(output.stdout, b"8 bad\xffname\n3 two\n", "native: {native}");
        assert_eq!(text(&output.stderr), "", "native: {native}");
        assert_eq!(output.status.code(), Some(0), "native: {native}");
    }
    let output = Command::new(env!("CARGO_BIN_EXE_tarn"))
        .arg("check")
        .arg(odd)
        .output()
        .unwrap();
    assert_eq!(
        text(&output.stderr),
        "tarn: `bad\u{fffd}name` is not UTF-8\n"
    );
    assert_eq!(output.status.code(), Some(2));
}

/// A program whose output goes to a pipe that is closed ends there, on both
/// backends: `prog | head -1` does not run on.
#[test]
fn a_closed_pipe_ends_the_program() {
    use std::io::{BufRead, BufReader};
    use std::os::unix::process::ExitStatusExt;

    let dir = scratch("pipe");
    let file = dir.join("many.tarn");
    std::fs::write(
        &file,
        "fn main(w: World) {\n  for i in 0..200000 {\n    w.out.print(\"line {i}\")\n  }\n  \
         w.err.print(\"went on to the end\")\n}\n",
    )
    .unwrap();
    for native in [false, true] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_tarn"));
        command.arg("run");
        if native {
            command.arg("--native");
        }
        let mut tarn = command
            .arg(&file)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut output = BufReader::new(tarn.stdout.take().unwrap());
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        assert_eq!(line, "line 0\n", "native: {native}");
        drop(output);
        let ended = tarn.wait_with_output().unwrap();
        assert_eq!(text(&ended.stderr), "", "native: {native}");
        // What a shell shows for either: 128 and the signal. The
        // interpreter is ended by the signal itself; for a compiled
        // program `tarn` passes on what ended it.
        let status = ended
            .status
            .code()
            .or(ended.status.signal().map(|signal| 128 + signal));
        assert_eq!(status, Some(141), "native: {native}");
    }
}
