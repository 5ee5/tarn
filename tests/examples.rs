//! The example programs must parse cleanly and already be in standard style.

use std::path::{Path, PathBuf};

use tarn::fmt;
use tarn::parser;
use tarn::source::FileId;

fn tarn_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .expect("read dir")
        .map(|e| e.expect("entry").path())
        .collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            tarn_files(&p, out);
        } else if p.extension().is_some_and(|e| e == "tarn") {
            out.push(p);
        }
    }
}

fn examples() -> Vec<PathBuf> {
    let mut files = Vec::new();
    tarn_files(Path::new("examples"), &mut files);
    assert!(
        files.len() >= 15,
        "expected at least 15 example files, found {}",
        files.len()
    );
    files
}

#[test]
fn examples_parse_without_errors() {
    for path in examples() {
        let text = std::fs::read_to_string(&path).expect("read");
        let parsed = parser::parse(FileId(0), &text);
        let messages: Vec<&str> = parsed.errors.iter().map(|d| d.message.as_str()).collect();
        assert!(messages.is_empty(), "{}: {messages:?}", path.display());
        assert!(
            !parsed.module.items.is_empty(),
            "{}: no items",
            path.display()
        );
    }
}

#[test]
fn examples_are_formatted() {
    for path in examples() {
        let text = std::fs::read_to_string(&path).expect("read");
        let formatted = fmt::format_source(&text).expect("parses");
        assert_eq!(
            formatted,
            text,
            "{} is not in standard style; run `tarn fmt examples`",
            path.display()
        );
    }
}
