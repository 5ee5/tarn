//! The two backends must agree.
//!
//! Random programs that pass the type checker are run with the interpreter
//! and as machine code. Standard output, standard error and the exit status
//! must be the same, byte for byte: also when the program stops with a
//! runtime error, whose message and position are part of the comparison.
//! The machine code runs with `TARN_LEAKS=1`: a program that finishes must
//! leave no object behind, and no program may touch an object it has freed.
//!
//! The runs are deterministic. `TARN_FUZZ=n` multiplies the number of
//! programs; `TARN_SEED=n` starts at a given seed to replay a failure.

mod support;

use std::path::PathBuf;
use std::process::Command;

use support::{fuzz, rounds, typed};
use tarn::check;
use tarn::diag;
use tarn::source::SourceMap;

struct Outcome {
    out: String,
    err: String,
    code: i32,
}

fn run(dir: &PathBuf, native: bool) -> Outcome {
    let mut command = Command::new(env!("CARGO_BIN_EXE_tarn"));
    command.current_dir(dir).arg("run");
    if native {
        command.arg("--native").env("TARN_LEAKS", "1");
    }
    let output = command.arg("program.tarn").output().expect("run tarn");
    Outcome {
        out: String::from_utf8_lossy(&output.stdout).into_owned(),
        err: String::from_utf8_lossy(&output.stderr).into_owned(),
        code: output.status.code().unwrap_or(-1),
    }
}

fn clipped(text: &str) -> String {
    if text.len() > 3000 {
        format!("{}...", &text[..text.floor_char_boundary(3000)])
    } else {
        text.to_string()
    }
}

/// Runs a program on both backends and compares. A program with type
/// errors is a mistake of the generator.
fn compare(name: &str, text: &str) {
    let mut map = SourceMap::new();
    let checked = check::check(&mut map, "program.tarn", text, &|_| None);
    let errors: Vec<_> = checked
        .diags
        .iter()
        .filter(|d| d.is_error())
        .cloned()
        .collect();
    assert!(
        errors.is_empty(),
        "the generator made a program with type errors:\n{}",
        diag::render_all(&errors, &map, false)
    );
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("backends-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create a directory");
    std::fs::write(dir.join("program.tarn"), text).expect("write the program");
    let interpreted = run(&dir, false);
    let mut compiled = run(&dir, true);
    let _ = std::fs::remove_dir_all(&dir);

    assert!(
        interpreted.code == 0 || interpreted.code == 101,
        "the interpreter ended with status {}:\n{}",
        interpreted.code,
        clipped(&interpreted.err)
    );
    // A program that finishes says how many objects are left.
    if compiled.code != 101 {
        let report = "TARN_LEAKS: 0 objects alive at exit\n";
        assert!(
            compiled.err.ends_with(report),
            "the compiled program left objects behind:\n{}",
            clipped(&compiled.err)
        );
        compiled.err.truncate(compiled.err.len() - report.len());
    }
    assert!(
        compiled.code == interpreted.code,
        "the exit status differs: interpreter {}, compiled {}\n--- interpreter\n{}\n--- compiled\n{}",
        interpreted.code,
        compiled.code,
        clipped(&interpreted.err),
        clipped(&compiled.err)
    );
    assert!(
        compiled.out == interpreted.out,
        "standard output differs\n--- interpreter\n{}\n--- compiled\n{}",
        clipped(&interpreted.out),
        clipped(&compiled.out)
    );
    assert!(
        compiled.err == interpreted.err,
        "standard error differs\n--- interpreter\n{}\n--- compiled\n{}",
        clipped(&interpreted.err),
        clipped(&compiled.err)
    );
}

#[test]
fn generated_programs_run_the_same_on_both_backends() {
    fuzz("backends", rounds(40), typed::program, |text| {
        compare("random", text)
    });
}

/// The generator is only useful if most of its programs get somewhere:
/// they pass the type checker, and a good share runs to the end.
#[test]
fn generated_programs_are_valid_and_mostly_finish() {
    let (mut finished, mut total) = (0, 0);
    for seed in 0..rounds(40) {
        let seed = seed + 1_000_000;
        let text = typed::program(seed);
        // The checked program cannot leave the thread it was made on.
        let outcome: Result<bool, String> =
            tarn::stack::with_stack(tarn::stack::RUN_STACK_BYTES, || {
                let mut map = SourceMap::new();
                let checked = check::check(&mut map, "program.tarn", &text, &|_| None);
                let errors: Vec<_> = checked
                    .diags
                    .iter()
                    .filter(|d| d.is_error())
                    .cloned()
                    .collect();
                if !errors.is_empty() {
                    return Err(diag::render_all(&errors, &map, false));
                }
                let mut machine = tarn::interp::Interp::new(&checked.program, &map, Vec::new());
                Ok(machine.run_entry().is_ok())
            });
        match outcome {
            Ok(ran) => finished += u64::from(ran),
            Err(errors) => panic!(
                "seed {seed}: the generator made a program with type errors:\n{errors}\n--- program\n{text}"
            ),
        }
        total += 1;
    }
    assert!(
        finished * 4 >= total,
        "only {finished} of {total} generated programs ran to the end"
    );
}
