//! Snapshot tests for error messages.
//!
//! Every `tests/errors/**/NAME.tarn` is checked and the rendered diagnostics
//! are compared with `NAME.stderr` beside it. Set `TARN_BLESS=1` to rewrite
//! the snapshots, then read the diff: the messages are part of the product.

use std::path::{Path, PathBuf};

use tarn::check;
use tarn::diag;
use tarn::parser;
use tarn::source::SourceMap;

fn cases(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .expect("read dir")
        .map(|e| e.expect("entry").path())
        .collect();
    entries.sort();
    for p in entries {
        // A `lib` directory holds modules that the cases beside it import.
        if p.is_dir() && p.file_name().is_some_and(|n| n == "lib") {
            continue;
        }
        if p.is_dir() {
            cases(&p, out);
        } else if p.extension().is_some_and(|e| e == "tarn") {
            out.push(p);
        }
    }
}

/// The cases in `tests/errors/syntax` go through the parser only; all
/// others through the whole checker.
fn render(path: &Path) -> String {
    let shown = path.to_string_lossy().replace('\\', "/");
    let mut map = SourceMap::new();
    if shown.contains("/syntax/") {
        let text = std::fs::read_to_string(path).expect("read");
        let file = map.add(shown, text.clone());
        let parsed = parser::parse(file, &text);
        return diag::render_all(&parsed.errors, &map, false);
    }
    let checked = check::check_file(&mut map, path).expect("read");
    diag::render_all(&checked.diags, &map, false)
}

#[test]
fn error_snapshots() {
    let bless = std::env::var_os("TARN_BLESS").is_some();
    let mut files = Vec::new();
    cases(Path::new("tests/errors"), &mut files);
    assert!(files.len() >= 30, "only {} error cases", files.len());
    let typed = files
        .iter()
        .filter(|f| !f.to_string_lossy().contains("syntax"))
        .count();
    assert!(typed >= 60, "only {typed} type error cases");
    let mut failures = Vec::new();
    for case in files {
        let got = render(&case);
        let snapshot = case.with_extension("stderr");
        if bless {
            std::fs::write(&snapshot, &got).expect("write");
        }
        let expected = std::fs::read_to_string(&snapshot).unwrap_or_default();
        if got.is_empty() {
            failures.push(format!("{}: no error was reported", case.display()));
        } else if got != expected {
            failures.push(format!(
                "{}: output differs from the snapshot\n--- expected ---\n{expected}--- got ---\n{got}",
                case.display()
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// One mistake must not hide the others: this file has six independent
/// errors, in six different constructs, and all of them are reported.
#[test]
fn independent_errors_are_all_reported() {
    let got = render(Path::new("tests/errors/syntax/many_errors.tarn"));
    let count = got.lines().filter(|l| l.starts_with("error")).count();
    assert_eq!(count, 6, "{got}");
}
