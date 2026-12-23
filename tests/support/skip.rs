//! A test that cannot run says so where it is seen.
//!
//! A few tests need programs that do not come with Rust: Neovim, QEMU, the
//! sources of AetherOS, a C compiler, Python. Where one is missing such a
//! test can test nothing. It does not fail, since nothing is known to be
//! wrong, but passing in silence would read as success. So a test that gives
//! up calls [`skip`]:
//!
//! - A line `SKIPPED suite::test: it needs ...` goes straight to standard
//!   error. `cargo test` captures what a test prints, but not this, so the
//!   line is in the ordinary output, next to the `ok` it qualifies.
//! - If `TARN_SKIPPED` names a file, the line is added to it. CI puts that
//!   file into the summary of the run.
//! - If `TARN_MUST_RUN` names the suite (suites separated by commas, or
//!   `all`), the test fails instead. That is how a machine that is meant to
//!   have the tools says so: a tool that went missing is then an error.
//!
//! This file is used by suites that need nothing else of `support`, so it
//! is also included on its own (`#[path]`).

use std::io::Write;

/// Whether `TARN_MUST_RUN` forbids the suite to skip anything.
fn must_run(suite: &str) -> bool {
    std::env::var("TARN_MUST_RUN").is_ok_and(|list| {
        list.split(',')
            .map(str::trim)
            .any(|name| name == "all" || name == suite)
    })
}

/// Reports that `test` of `suite` tests nothing here, because it needs
/// `needs` (a phrase: "`nvim` and `cc`"). The caller returns afterwards.
pub fn skip(suite: &str, test: &str, needs: &str) {
    assert!(
        !must_run(suite),
        "{suite}::{test} needs {needs}, and TARN_MUST_RUN says it may not be skipped"
    );
    let line = format!("SKIPPED {suite}::{test}: it needs {needs}\n");
    // Not `eprint!`: the test harness would keep that to itself.
    let _ = std::io::stderr().write_all(line.as_bytes());
    if let Some(path) = std::env::var_os("TARN_SKIPPED").filter(|p| !p.is_empty()) {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path);
        match file {
            // One write per line: tests of several suites add to the file.
            Ok(mut file) => {
                let _ = file.write_all(line.as_bytes());
            }
            Err(e) => panic!("TARN_SKIPPED: cannot write {}: {e}", path.display()),
        }
    }
}
