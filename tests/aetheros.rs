//! Programs on AetherOS, booted in QEMU.
//!
//! Three sets of programs are compiled with `tarn build --target aetheros`
//! and put on the system's disk:
//!
//! - the cases of `tests/programs.rs` (everything under `tests/run`, and the
//!   examples), except the ones named in [`SKIPPED`] with the reason;
//! - the cases under `tests/aetheros/cases`, which are about this system:
//!   its files, its programs, its clock and its fixed memory. They have the
//!   same files beside them, and `NAME.memory` for `--memory`;
//! - the Lox interpreter of `apps/lox`, once for each script in its tests.
//!
//! The first program the system starts is `tests/aetheros/runner.tarn`,
//! itself a Tarn program. It runs each case, compares its standard output
//! and exit status with what is recorded, and says what it found on the
//! console. This test reads the console from QEMU's serial line: the
//! verdicts, and what the programs wrote to standard error, which on
//! AetherOS cannot be caught any other way.
//!
//! AetherOS is built from a copy of its sources under `target/`; the
//! checkout itself is only read. The sources are looked for in
//! `TARN_AETHEROS`, then in `../aetheros`, and the firmware in `OVMF_CODE`,
//! then in the usual places. Where the sources, the firmware or a tool is
//! missing, the test says so (`support/skip.rs`: a `SKIPPED` line in the
//! output, or a failure if `TARN_MUST_RUN` names `aetheros`) and passes
//! without having tested anything.

#[path = "support/skip.rs"]
mod skip;

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const TARN: &str = env!("CARGO_BIN_EXE_tarn");

/// The kernel's command line: report the end of the first program to QEMU,
/// start no desktop, and start the runner first.
const COMMAND_LINE: &str = "test nogui init=/bin/tarn-init";

/// The memory the cases are built with unless they say otherwise, in MiB:
/// what `tarn build` gives a program that does not ask.
const MEMORY: usize = 64;

/// Cases of `tests/programs.rs` that cannot run here, and why. A case with
/// a `.in` file is left out too: a program started by another has the
/// console as its standard input.
const SKIPPED: &[(&str, &str)] = &[
    (
        "tests/run/basic/stdin_empty.tarn",
        "reads standard input, which is the console here",
    ),
    (
        "examples/wordfreq.tarn",
        "reads standard input, which is the console here",
    ),
    ("tests/run/basic/env.tarn", "AetherOS has no environment"),
    (
        "tests/run/basic/fs_real.tarn",
        "finds its directory in the environment; tests/aetheros/cases/files.tarn does the same work",
    ),
    (
        "tests/run/basic/fs_jail.tarn",
        "is about symbolic links, which AetherOS does not have, and makes them with ln",
    ),
    (
        "tests/run/basic/proc.tarn",
        "runs Linux programs; tests/aetheros/cases/programs.tarn runs the ones of AetherOS",
    ),
    (
        "tests/run/basic/clock.tarn",
        "expects the date; tests/aetheros/cases/clock.tarn is about the clock AetherOS has",
    ),
];

/// Files of this project that a case reads, besides the ones its arguments
/// name. They are put on the disk under the same paths.
const READS: &[(&str, &[&str])] = &[(
    "tests/run/basic/fs_missing.tarn",
    &["tests/run/basic/fs_missing.tarn", "tests/run/errors/lib"],
)];

struct Case {
    /// How messages name it.
    name: String,
    program: PathBuf,
    memory: usize,
    args: Vec<String>,
    out: Vec<u8>,
    err: Vec<u8>,
    code: i32,
    /// Files and directories to put on the disk.
    reads: Vec<PathBuf>,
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

/// A case whose expectations are the files beside `expect`.
fn recorded(program: PathBuf, expect: &Path) -> Case {
    let read = |extension: &str| std::fs::read(expect.with_extension(extension)).ok();
    let text = |extension: &str| read(extension).map(|b| String::from_utf8(b).expect("UTF-8"));
    let args: Vec<String> = text("args")
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect();
    let name = program.display().to_string();
    let mut reads: Vec<PathBuf> = args
        .iter()
        .map(PathBuf::from)
        .filter(|path| path.is_relative() && path.is_file())
        .collect();
    if let Some((_, more)) = READS.iter().find(|(case, _)| *case == name) {
        reads.extend(more.iter().map(PathBuf::from));
    }
    Case {
        out: read("out").unwrap_or_else(|| panic!("{name} has no recorded output")),
        err: read("err").unwrap_or_default(),
        code: text("code").map_or(0, |t| t.trim().parse().expect("a number in .code")),
        memory: text("memory").map_or(MEMORY, |t| t.trim().parse().expect("a number in .memory")),
        name,
        program,
        args,
        reads,
    }
}

/// What the comments of a Lox script say it does (as in `tests/apps.rs`).
fn lox_case(script: &Path) -> Case {
    let text = std::fs::read_to_string(script).expect("read a script");
    let (mut out, mut err, mut code) = (String::new(), String::new(), 0);
    for (index, line) in text.lines().enumerate() {
        let number = index + 1;
        let after = |marker: &str| line.find(marker).map(|at| &line[at + marker.len()..]);
        if let Some(rest) = after("// expect runtime error: ") {
            err += &format!("{rest}\n[line {number}]\n");
            code = 70;
        } else if let Some(rest) = after("// expect: ") {
            out += rest;
            out.push('\n');
        } else if line.ends_with("// expect:") {
            out.push('\n');
        } else if let Some(rest) = after("// [line ") {
            err += &format!("[line {rest}\n");
            code = 65;
        } else if let Some(rest) = after("// Error") {
            err += &format!("[line {number}] Error{rest}\n");
            code = 65;
        }
    }
    Case {
        name: format!("apps/lox/lox.tarn {}", script.display()),
        program: PathBuf::from("apps/lox/lox.tarn"),
        memory: MEMORY,
        args: vec![script.display().to_string()],
        out: out.into_bytes(),
        err: err.into_bytes(),
        code,
        reads: vec![script.to_path_buf()],
    }
}

/// The cases, and the ones left out with the reason for each.
fn cases() -> (Vec<Case>, Vec<(String, &'static str)>) {
    let mut found: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut programs = Vec::new();
    walk(Path::new("tests/run"), &mut programs, "tarn");
    for program in programs {
        let expect = program.with_extension("");
        found.push((program, expect));
    }
    let mut outputs = Vec::new();
    walk(Path::new("tests/examples"), &mut outputs, "out");
    for out in outputs {
        let expect = out.with_extension("");
        let name = expect.strip_prefix("tests/examples").expect("an example");
        found.push((
            Path::new("examples").join(name).with_extension("tarn"),
            expect,
        ));
    }

    let (mut cases, mut skipped) = (Vec::new(), Vec::new());
    for (program, expect) in found {
        let name = program.display().to_string();
        if let Some((_, why)) = SKIPPED.iter().find(|(case, _)| *case == name) {
            skipped.push((name, *why));
        } else if expect.with_extension("in").exists() {
            skipped.push((name, "reads standard input, which is the console here"));
        } else {
            cases.push(recorded(program, &expect));
        }
    }
    for (name, _) in SKIPPED {
        assert!(
            skipped.iter().any(|(case, _)| case == name),
            "{name} is to be skipped but is not a case"
        );
    }

    let mut own = Vec::new();
    walk(Path::new("tests/aetheros/cases"), &mut own, "tarn");
    for program in own {
        let expect = program.with_extension("");
        cases.push(recorded(program, &expect));
    }

    let mut scripts: Vec<PathBuf> = std::fs::read_dir("apps/lox/tests")
        .expect("read apps/lox/tests")
        .map(|entry| entry.expect("read an entry").path())
        .filter(|path| path.extension().is_some_and(|e| e == "lox"))
        .collect();
    scripts.sort();
    cases.extend(scripts.iter().map(|script| lox_case(script)));
    (cases, skipped)
}

// ---- What the test needs ----

fn sources() -> Option<PathBuf> {
    let dir = match std::env::var_os("TARN_AETHEROS").filter(|d| !d.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from("../aetheros"),
    };
    dir.join("user/libc/src/crt0.asm").is_file().then_some(dir)
}

fn firmware() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("OVMF_CODE").filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(path));
    }
    [
        "/usr/share/edk2/OvmfX64/OVMF_CODE.fd",
        "/usr/share/OVMF/OVMF_CODE.fd",
        "/usr/share/OVMF/OVMF_CODE_4M.fd",
        "/usr/share/ovmf/OVMF.fd",
        "/usr/share/edk2-ovmf/x64/OVMF_CODE.fd",
        "/usr/share/edk2-ovmf/OVMF_CODE.fd",
        "/usr/share/edk2/ovmf/OVMF_CODE.fd",
        "/usr/share/qemu/OVMF.fd",
    ]
    .iter()
    .map(PathBuf::from)
    .find(|path| path.is_file())
}

fn on_path(tool: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(tool).is_file()))
}

/// What is missing for this test, if anything is.
fn missing() -> Option<String> {
    if sources().is_none() {
        return Some("the AetherOS sources (TARN_AETHEROS, or ../aetheros)".to_string());
    }
    if firmware().is_none() {
        return Some("UEFI firmware for QEMU (OVMF_CODE)".to_string());
    }
    [
        "qemu-system-x86_64",
        "cargo",
        "gcc",
        "nasm",
        "ar",
        "ld",
        "mke2fs",
        "debugfs",
        "e2fsck",
    ]
    .iter()
    .find(|tool| !on_path(tool))
    .map(|tool| format!("`{tool}`"))
}

// ---- Building ----

fn run(command: &mut Command, what: &str) -> String {
    let output = command
        .output()
        .unwrap_or_else(|e| panic!("cannot run {what}: {e}"));
    assert!(
        output.status.success(),
        "{what} failed:\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// Makes `to` a copy of the source tree `from`, without its build outputs
/// and history. Files that are the same already are left alone, so that a
/// build in the copy has nothing to redo.
fn mirror(from: &Path, to: &Path) {
    let outside = |name: &std::ffi::OsStr| name == "target" || name == ".git";
    std::fs::create_dir_all(to).expect("create the copy");
    let mut wanted = Vec::new();
    for entry in std::fs::read_dir(from).expect("read the sources") {
        let entry = entry.expect("read an entry");
        let name = entry.file_name();
        if outside(&name) {
            continue;
        }
        let (source, copy) = (entry.path(), to.join(&name));
        if source.is_dir() {
            mirror(&source, &copy);
        } else {
            let data = std::fs::read(&source).expect("read a source file");
            if std::fs::read(&copy).ok().as_ref() != Some(&data) {
                std::fs::write(&copy, data).expect("write a copy");
            }
        }
        wanted.push(name);
    }
    for entry in std::fs::read_dir(to).expect("read the copy") {
        let entry = entry.expect("read an entry");
        let name = entry.file_name();
        if outside(&name) || wanted.contains(&name) {
            continue;
        }
        if entry.path().is_dir() {
            std::fs::remove_dir_all(entry.path()).expect("remove a stale directory");
        } else {
            std::fs::remove_file(entry.path()).expect("remove a stale file");
        }
    }
}

/// Builds AetherOS in `copy` with its own build tool and returns the disk
/// image and the image of the root file system that is inside it.
fn build_system(copy: &Path) -> (PathBuf, PathBuf) {
    let mut cargo = Command::new("cargo");
    cargo
        .args(["xtask", "disk", "--cmdline", COMMAND_LINE])
        .current_dir(copy);
    // The copy chooses its own toolchain and flags; what the build of this
    // test set for itself must not leak into it.
    for (name, _) in std::env::vars_os() {
        let name = name.to_string_lossy().into_owned();
        let ours = (name.starts_with("CARGO") && name != "CARGO_HOME")
            || name.starts_with("RUSTC")
            || name == "RUSTFLAGS"
            || name == "RUSTDOC"
            || name == "RUSTUP_TOOLCHAIN";
        if ours {
            cargo.env_remove(&name);
        }
    }
    let said = run(&mut cargo, "the AetherOS build (`cargo xtask disk`)");
    let disk = PathBuf::from(said.trim());
    let root = disk.with_file_name("rootfs.img");
    assert!(disk.is_file(), "no disk image at {}", disk.display());
    assert!(root.is_file(), "no root image at {}", root.display());
    (disk, root)
}

/// Where the second partition of a GPT disk image starts and how long it
/// is, in bytes.
fn root_partition(disk: &[u8]) -> (usize, usize) {
    const SECTOR: usize = 512;
    let word = |at: usize| u64::from_le_bytes(disk[at..at + 8].try_into().unwrap()) as usize;
    let half = |at: usize| u32::from_le_bytes(disk[at..at + 4].try_into().unwrap()) as usize;
    assert_eq!(
        &disk[SECTOR..SECTOR + 8],
        b"EFI PART",
        "not a GPT disk image"
    );
    let entries = word(SECTOR + 72) * SECTOR;
    assert!(half(SECTOR + 80) >= 2, "the disk has no second partition");
    let entry = entries + half(SECTOR + 84);
    let (first, last) = (word(entry + 32), word(entry + 40));
    assert!(
        first > 0 && last >= first,
        "the disk has no second partition"
    );
    (first * SECTOR, (last - first + 1) * SECTOR)
}

/// Compiles a program for AetherOS.
fn compile(program: &Path, memory: usize, sources: &Path, out: &Path) -> Result<(), String> {
    let output = Command::new(TARN)
        .args(["build", "--target", "aetheros", "--memory"])
        .arg(memory.to_string())
        .arg("--aetheros")
        .arg(sources)
        .arg(program)
        .arg("-o")
        .arg(out)
        .output()
        .expect("start tarn");
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "{} does not build for AetherOS:\n{}",
            program.display(),
            String::from_utf8_lossy(&output.stderr)
        ))
    }
}

/// Runs `job` for every item on a few threads and collects the failures.
fn for_each<T: Sync>(items: &[T], job: impl Fn(&T) -> Result<(), String> + Sync) -> Vec<String> {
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
                    let Some(item) = items.get(i) else { break };
                    if let Err(failure) = job(item) {
                        failures.lock().expect("no panic").push(failure);
                    }
                }
            });
        }
    });
    let mut failures = failures.into_inner().expect("no panic");
    failures.sort();
    failures
}

// ---- The disk ----

/// Commands for `debugfs` that fill a root file system.
#[derive(Default)]
struct Script {
    commands: String,
    made: Vec<PathBuf>,
    /// Bytes of file contents so far.
    size: u64,
}

impl Script {
    fn directory(&mut self, path: &Path) {
        if path.as_os_str().is_empty()
            || path == Path::new("/")
            || self.made.iter().any(|d| d == path)
        {
            return;
        }
        if let Some(parent) = path.parent() {
            self.directory(parent);
        }
        self.commands += &format!("mkdir {}\n", path.display());
        self.made.push(path.to_path_buf());
    }

    /// Puts the file `host` on the disk at `path`, owned by root.
    fn file(&mut self, host: &Path, path: &Path, mode: &str) {
        assert!(
            !path.to_string_lossy().contains(' ') && !host.to_string_lossy().contains(' '),
            "debugfs takes no spaces in {} or {}",
            host.display(),
            path.display()
        );
        if let Some(parent) = path.parent() {
            self.directory(parent);
        }
        let on_disk = path.display();
        self.commands += &format!(
            "write {} {on_disk}\nsif {on_disk} mode {mode}\nsif {on_disk} uid 0\nsif {on_disk} gid 0\n",
            host.display()
        );
        self.size += std::fs::metadata(host).map_or(0, |m| m.len());
    }

    /// A file or a whole directory of this project, under the same path.
    fn project(&mut self, path: &Path) {
        let on_disk = Path::new("/").join(path);
        if self.commands.contains(&format!(" {}\n", on_disk.display())) {
            return;
        }
        if path.is_dir() {
            self.directory(&on_disk);
            let mut entries: Vec<PathBuf> = std::fs::read_dir(path)
                .expect("read a directory")
                .map(|e| e.expect("read an entry").path())
                .collect();
            entries.sort();
            for entry in entries {
                self.project(&entry);
            }
        } else {
            let host = std::path::absolute(path).expect("an absolute path");
            self.file(&host, &on_disk, "0100644");
        }
    }
}

// ---- Booting ----

/// Boots the disk image and returns what came over the serial line and
/// QEMU's exit status.
fn boot(disk: &Path, firmware: &Path, limit: Duration) -> (String, Option<i32>) {
    let kvm = Path::new("/dev/kvm").exists()
        && std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/kvm")
            .is_ok();
    let mut qemu = Command::new("qemu-system-x86_64");
    qemu.args(["-machine", if kvm { "q35,accel=kvm:tcg" } else { "q35" }])
        .args(["-cpu", if kvm { "host" } else { "max" }])
        .args(["-m", "512M", "-smp", "4"])
        .arg("-drive")
        .arg(format!(
            "if=pflash,format=raw,readonly=on,file={}",
            firmware.display()
        ))
        .args([
            "-no-reboot",
            "-device",
            "isa-debug-exit,iobase=0xf4,iosize=0x04",
        ])
        .arg("-drive")
        .arg(format!(
            "id=disk0,if=none,format=raw,file={}",
            disk.display()
        ))
        .args([
            "-device",
            "ich9-ahci,id=ahci",
            "-device",
            "ide-hd,bus=ahci.0,drive=disk0",
        ])
        .args([
            "-nic", "none", "-display", "none", "-serial", "stdio", "-monitor", "none",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = qemu.spawn().expect("start qemu-system-x86_64");
    let mut serial = child.stdout.take().expect("QEMU's output");
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = serial.read_to_end(&mut bytes);
        bytes
    });
    let started = Instant::now();
    let status = loop {
        match child.try_wait().expect("wait for QEMU") {
            Some(status) => break status.code(),
            None if started.elapsed() > limit => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    };
    let bytes = reader.join().expect("read QEMU's output");
    let mut complaints = String::new();
    if let Some(mut stderr) = child.stderr.take() {
        let _ = stderr.read_to_string(&mut complaints);
    }
    let text = String::from_utf8_lossy(&bytes).replace("\r\n", "\n");
    (text + &complaints, status)
}

/// What QEMU exits with when the kernel reports success: the value 0x10
/// written to the debug-exit device, shifted and with the low bit set.
const QEMU_SUCCESS: i32 = 0x21;

#[test]
fn programs_run_on_aetheros_in_qemu() {
    if let Some(what) = missing() {
        skip::skip("aetheros", "programs_run_on_aetheros_in_qemu", &what);
        return;
    }
    let sources = sources().expect("checked above");
    let firmware = firmware().expect("checked above");
    let work = Path::new(env!("CARGO_TARGET_TMPDIR")).join("aetheros");
    let work = std::path::absolute(&work).expect("an absolute path");
    std::fs::create_dir_all(&work).expect("create the work directory");

    // AetherOS itself, from a copy of its sources.
    let copy = work.join("src");
    mirror(&sources, &copy);
    let (disk_image, root_image) = build_system(&copy);

    // The programs. A program that several cases run is built once.
    let (cases, skipped) = cases();
    let programs_dir = work.join("programs");
    let _ = std::fs::remove_dir_all(&programs_dir);
    std::fs::create_dir_all(&programs_dir).expect("create a directory");
    let mut builds: Vec<(PathBuf, usize, PathBuf)> = Vec::new();
    let mut program_of: HashMap<(PathBuf, usize), usize> = HashMap::new();
    for case in &cases {
        program_of
            .entry((case.program.clone(), case.memory))
            .or_insert_with(|| {
                let out = programs_dir.join(format!("p{:03}", builds.len()));
                builds.push((case.program.clone(), case.memory, out));
                builds.len() - 1
            });
    }
    let runner = programs_dir.join("tarn-init");
    builds.push((
        PathBuf::from("tests/aetheros/runner.tarn"),
        64,
        runner.clone(),
    ));
    let failures = for_each(&builds, |(program, memory, out)| {
        compile(program, *memory, &sources, out)
    });
    assert!(failures.is_empty(), "{}", failures.join("\n"));

    // The cases, as many to a disk as fit on it comfortably.
    const ROOM: u64 = 9 << 20;
    let mut batches: Vec<Vec<usize>> = vec![Vec::new()];
    let mut used = 0;
    let mut on_disk: Vec<usize> = Vec::new();
    for (index, case) in cases.iter().enumerate() {
        let program = program_of[&(case.program.clone(), case.memory)];
        let mut size = case.out.len() as u64 + 4096;
        if !on_disk.contains(&program) {
            size += std::fs::metadata(&builds[program].2)
                .expect("a program")
                .len();
        }
        if used + size > ROOM && !batches.last().expect("a batch").is_empty() {
            batches.push(Vec::new());
            on_disk.clear();
            used = 0;
        }
        if !on_disk.contains(&program) {
            on_disk.push(program);
        }
        used += size;
        batches.last_mut().expect("a batch").push(index);
    }

    let mut problems = String::new();
    let mut passed = 0;
    let started = Instant::now();
    for (number, batch) in batches.iter().enumerate() {
        let dir = work.join(format!("boot{number}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create a directory");
        // `/bin` is there already; every other directory is made.
        let mut script = Script {
            made: vec![PathBuf::from("/bin")],
            ..Script::default()
        };
        script.file(&runner, Path::new("/bin/tarn-init"), "0100755");
        let mut manifest = String::new();
        let mut placed: Vec<usize> = Vec::new();
        for &index in batch {
            let case = &cases[index];
            let program = program_of[&(case.program.clone(), case.memory)];
            if !placed.contains(&program) {
                placed.push(program);
                script.file(
                    &builds[program].2,
                    &PathBuf::from(format!("/t/p{program:03}")),
                    "0100755",
                );
            }
            let expected = dir.join(format!("{index:03}.out"));
            std::fs::write(&expected, &case.out).expect("write an expectation");
            script.file(
                &expected,
                &PathBuf::from(format!("/t/{index:03}.out")),
                "0100644",
            );
            for path in &case.reads {
                script.project(path);
            }
            manifest += &format!("{index:03}\tp{program:03}\t{}", case.code);
            for arg in &case.args {
                assert!(
                    !arg.contains(['\t', '\n']),
                    "{}: an argument with a tab or a line break does not fit the manifest",
                    case.name
                );
                manifest += &format!("\t{arg}");
            }
            manifest.push('\n');
        }
        let manifest_file = dir.join("manifest");
        std::fs::write(&manifest_file, manifest).expect("write the manifest");
        script.file(&manifest_file, Path::new("/t/manifest"), "0100644");

        // The root file system with the cases in it, then the disk with
        // that root file system in place of its own.
        let root = dir.join("root.img");
        std::fs::copy(&root_image, &root).expect("copy the root image");
        let commands = dir.join("commands.debugfs");
        std::fs::write(&commands, &script.commands).expect("write the commands");
        let output = Command::new("debugfs")
            .arg("-w")
            .arg("-f")
            .arg(&commands)
            .arg(&root)
            .output()
            .expect("run debugfs");
        let said = String::from_utf8_lossy(&output.stderr).into_owned()
            + &String::from_utf8_lossy(&output.stdout);
        // debugfs goes on after a failed command and still exits with 0.
        let refused: Vec<&str> = said
            .lines()
            .filter(|line| {
                !line.starts_with("debugfs")
                    && !line.starts_with("Allocated inode")
                    && !line.trim().is_empty()
            })
            .collect();
        assert!(
            output.status.success() && refused.is_empty(),
            "debugfs could not fill the disk:\n{}",
            refused.join("\n")
        );
        run(
            Command::new("e2fsck").args(["-f", "-n"]).arg(&root),
            "the check of the root file system",
        );
        let mut disk = std::fs::read(&disk_image).expect("read the disk image");
        let (offset, room) = root_partition(&disk);
        let filled = std::fs::read(&root).expect("read the root image");
        assert!(filled.len() <= room, "the root image outgrew its partition");
        disk[offset..offset + filled.len()].copy_from_slice(&filled);
        let disk_file = dir.join("disk.img");
        std::fs::write(&disk_file, disk).expect("write the disk image");

        let (serial, status) = boot(&disk_file, &firmware, Duration::from_secs(600));
        std::fs::write(dir.join("serial.log"), &serial).expect("write the log");
        let _ = std::fs::remove_file(&disk_file);
        let ended = format!("aetheros-run: done, {0} of {0} passed\n", batch.len());
        let tail = |text: &str| {
            let lines: Vec<&str> = text.lines().collect();
            lines[lines.len().saturating_sub(25)..].join("\n")
        };
        if status != Some(QEMU_SUCCESS) {
            problems += &format!(
                "boot {number}: QEMU ended with {status:?} (a time limit, if None); the serial line ended with:\n{}\n",
                tail(&serial)
            );
        }
        for &index in batch {
            let case = &cases[index];
            let begin = format!("aetheros-run: begin {index:03}\n");
            let Some(at) = serial.find(&begin) else {
                problems += &format!("{}: was not run\n", case.name);
                continue;
            };
            let rest = &serial[at + begin.len()..];
            let Some(end) = rest.find("\naetheros-run: ") else {
                problems += &format!("{}: did not come to an end:\n{}\n", case.name, tail(rest));
                continue;
            };
            let (wrote, verdict) = (&rest[..end], rest[end + 1..].lines().next().unwrap_or(""));
            let mut wrong = String::new();
            if verdict != format!("aetheros-run: ok {index:03}") {
                wrong += &format!("  {verdict}\n");
            }
            if wrote.as_bytes() != case.err.as_slice() {
                wrong += &format!(
                    "  standard error differs\n--- expected\n{}\n--- got\n{wrote}\n",
                    String::from_utf8_lossy(&case.err)
                );
            }
            if wrong.is_empty() {
                passed += 1;
            } else {
                problems += &format!("{}:\n{wrong}", case.name);
            }
        }
        if !serial.contains(&ended) {
            problems += &format!(
                "boot {number}: the runner did not report that all {} passed\n",
                batch.len()
            );
        }
    }

    // Said where it is seen, not printed into what the harness keeps: a
    // case that was left out is not a case that passed.
    for (name, why) in &skipped {
        skip::say(&format!("NOT RUN on AetherOS: {name}: {why}"));
    }
    skip::say(&format!(
        "aetheros: {passed} of {} programs did on AetherOS what is recorded, {} were left out",
        cases.len(),
        skipped.len()
    ));
    println!(
        "{} boots and {:.1} s",
        batches.len(),
        started.elapsed().as_secs_f32()
    );
    assert!(problems.is_empty(), "{problems}");
    assert_eq!(passed, cases.len());
    assert!(cases.len() >= 100, "only {} cases", cases.len());
}
