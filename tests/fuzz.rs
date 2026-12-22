//! Randomised tests for the lexer, parser, formatter and type checker.
//!
//! - No input may crash or hang the parser or the type checker, and every
//!   error they report must point inside a file.
//! - A program the type checker accepts is complete: every type in it is
//!   known.
//! - Whatever parses without errors must format to text that parses to the
//!   same tree, keeps every comment, and does not change when formatted
//!   again.
//!
//! The runs are deterministic. `TARN_FUZZ=n` multiplies the number of
//! rounds; `TARN_SEED=n` starts at a given seed to replay a failure.

mod support;

use std::path::Path;

use support::{Rng, fuzz, programs, rounds, tarn_files, verify};
use tarn::check;
use tarn::diag;
use tarn::fmt;
use tarn::parser;
use tarn::source::{FileId, SourceMap, Span};

/// The syntax tree as text, with positions left out.
fn tree(text: &str) -> String {
    format!("{:?}", parser::parse(FileId(0), text).module.items)
}

fn comments(text: &str) -> Vec<String> {
    parser::parse(FileId(0), text)
        .module
        .comments
        .into_iter()
        .map(|c| c.text)
        .collect()
}

fn check_span(span: Span, text: &str) {
    let (lo, hi) = (span.lo as usize, span.hi as usize);
    assert!(
        lo <= hi && hi <= text.len(),
        "span {lo}..{hi} is outside the file (length {})",
        text.len()
    );
    assert!(
        text.is_char_boundary(lo) && text.is_char_boundary(hi),
        "span {lo}..{hi} splits a character"
    );
}

/// The properties that hold for every input.
fn check_any(text: &str) {
    let mut map = SourceMap::new();
    let file = map.add("fuzz.tarn", text.to_string());
    let parsed = parser::parse(file, text);
    for d in &parsed.errors {
        assert!(!d.message.is_empty());
        check_span(d.span, text);
        for note in &d.notes {
            if let Some(span) = note.span {
                check_span(span, text);
            }
        }
    }
    let rendered = diag::render_all(&parsed.errors, &map, false);
    assert_eq!(rendered.is_empty(), parsed.errors.is_empty());
    if parsed.errors.is_empty() {
        check_formatting(text);
    }
}

/// The type checker must accept any text: it reports errors with positions
/// inside the files, and what it accepts is complete enough to run.
/// `load` supplies the modules that the text imports.
fn check_types_with(text: &str, load: check::Loader) {
    let mut map = SourceMap::new();
    let mut checked = check::check(&mut map, "fuzz.tarn", text, load);
    for d in &checked.diags {
        assert!(!d.message.is_empty());
        let spans = std::iter::once(d.span).chain(d.notes.iter().filter_map(|n| n.span));
        for span in spans {
            assert!(
                (span.file.0 as usize) < map.len(),
                "a span names a file that does not exist"
            );
            check_span(span, &map.file(span.file).text);
        }
    }
    let rendered = diag::render_all(&checked.diags, &map, false);
    assert_eq!(rendered.is_empty(), checked.diags.is_empty());
    if checked.diags.is_empty()
        && let Err(problems) = verify(&mut checked.program)
    {
        panic!("the checker accepted a program that is not complete:\n{problems}");
    }
}

fn check_types(text: &str) {
    check_types_with(text, &|_| None);
}

/// The properties that hold for every input without syntax errors.
fn check_formatting(text: &str) {
    let out = fmt::format_source(text).expect("the input has no syntax errors");
    let mut map = SourceMap::new();
    let file = map.add("formatted.tarn", out.clone());
    let reparsed = parser::parse(file, &out);
    assert!(
        reparsed.errors.is_empty(),
        "the formatted text does not parse:\n{}\n--- formatted ---\n{out}",
        diag::render_all(&reparsed.errors, &map, false)
    );
    assert!(
        tree(text) == tree(&out),
        "formatting changed the syntax tree\n--- formatted ---\n{out}"
    );
    assert_eq!(
        comments(text),
        comments(&out),
        "formatting changed the comments\n--- formatted ---\n{out}"
    );
    let again = fmt::format_source(&out).expect("the formatted text parses");
    assert!(
        again == out,
        "formatting twice changed the text\n--- first ---\n{out}\n--- second ---\n{again}"
    );
    assert!(out.is_empty() || out.ends_with('\n'), "no final newline");
    // No line ends in a space, unless the space is part of a raw string,
    // where every character is content.
    let raw = raw_strings(&tarn::lexer::lex(file, &out).tokens);
    let mut start = 0;
    for line in out.split_inclusive('\n') {
        let text = line.strip_suffix('\n').unwrap_or(line);
        let end = start + text.len();
        let in_raw = raw.iter().any(|&(lo, hi)| lo < end && end < hi);
        assert!(
            in_raw || text == text.trim_end(),
            "trailing space in {text:?}\n--- formatted ---\n{out}"
        );
        start += line.len();
    }
}

/// Where the raw strings of a token list start and end, also those inside
/// the interpolations of other strings.
fn raw_strings(tokens: &[tarn::lexer::Token]) -> Vec<(usize, usize)> {
    use tarn::lexer::{StrTok, TokenKind};
    let mut found = Vec::new();
    for token in tokens {
        let TokenKind::Str(parts) = &token.kind else {
            continue;
        };
        for part in parts {
            match part {
                StrTok::Raw { span, .. } => found.push((span.lo as usize, span.hi as usize)),
                StrTok::Interp { tokens, .. } => found.extend(raw_strings(tokens)),
                StrTok::Lit { .. } => {}
            }
        }
    }
    found
}

const SOUP: &[&str] = &[
    "fn",
    "let",
    "var",
    "if",
    "else",
    "match",
    "while",
    "for",
    "in",
    "return",
    "break",
    "continue",
    "struct",
    "enum",
    "use",
    "pub",
    "test",
    "assert",
    "and",
    "or",
    "not",
    "true",
    "false",
    "self",
    "(",
    ")",
    "[",
    "]",
    "{",
    "}",
    ",",
    ":",
    ".",
    "..",
    "..=",
    "=>",
    "->",
    "=",
    "==",
    "!=",
    "<",
    "<=",
    ">",
    ">=",
    "+",
    "-",
    "*",
    "/",
    "%",
    "+=",
    "-=",
    "&",
    "|",
    "^",
    "~",
    "<<",
    ">>",
    "?",
    "_",
    ";",
    "x",
    "y",
    "name",
    "Point",
    "T",
    "Some",
    "None",
    "0",
    "1",
    "42",
    "0x1F",
    "1.5",
    "2e9",
    "'a'",
    "'",
    "\"\"",
    "\"text\"",
    "\"a{x}b\"",
    "\"{",
    "}\"",
    "\"",
    "\\",
    "// note",
    "/*",
    "*/",
    "#",
    "@",
    "`",
    "&&",
    "||",
    "!",
    "++",
    "--",
    "\n",
    "\n",
    "\n",
    "\n  ",
    "  ",
    "\t",
];

fn soup(seed: u64) -> String {
    let mut r = Rng::new(seed);
    let n = r.range(0, 60);
    let mut out = String::new();
    for _ in 0..n {
        out.push_str(r.pick(SOUP));
        if r.chance(70) {
            out.push(' ');
        }
    }
    out
}

fn noise(seed: u64) -> String {
    let mut r = Rng::new(seed);
    let n = r.range(0, 120);
    let mut out = String::new();
    for _ in 0..n {
        let c = match r.below(10) {
            // Printable ASCII, the bulk of what a source file holds.
            0..=5 => char::from(r.range(32, 126) as u8),
            6 => *r.pick(&['\n', '\t', '\r', ' ', '\0']),
            7 => *r.pick(&['"', '\'', '{', '}', '\\', '(', ')', '[', ']', '/']),
            // Any character at all, including ones outside the basic plane.
            _ => char::from_u32(r.below(0x11_0000) as u32).unwrap_or('\u{fffd}'),
        };
        out.push(c);
    }
    out
}

/// Every `.tarn` file in the repository: valid programs and broken ones.
fn corpus() -> Vec<String> {
    let mut files = tarn_files(Path::new("examples"));
    files.extend(tarn_files(Path::new("tests")));
    files.extend(tarn_files(Path::new("std")));
    assert!(files.len() > 50);
    files
        .iter()
        .map(|p| std::fs::read_to_string(p).expect("read"))
        .collect()
}

/// A corpus file with a few random edits: the kind of text an editor holds
/// while someone is typing.
fn mutate(seed: u64, corpus: &[String]) -> String {
    let mut r = Rng::new(seed);
    let mut chars: Vec<char> = r.pick(corpus).chars().collect();
    for _ in 0..r.range(1, 4) {
        if chars.is_empty() {
            break;
        }
        let at = r.below(chars.len());
        let len = r.range(1, 12).min(chars.len() - at);
        match r.below(6) {
            0 => {
                chars.drain(at..at + len);
            }
            1 => {
                let copy: Vec<char> = chars[at..at + len].to_vec();
                let to = r.below(chars.len());
                chars.splice(to..to, copy);
            }
            2 => {
                let token: Vec<char> = r.pick(SOUP).chars().collect();
                chars.splice(at..at, token);
            }
            3 => chars[at] = *r.pick(&['(', ')', '{', '}', '[', ']', '"', '\n', ' ', ',', '.']),
            4 => chars.truncate(at),
            _ => {
                let other = r.below(chars.len());
                chars.swap(at, other);
            }
        }
    }
    chars.into_iter().collect()
}

#[test]
fn random_characters_never_crash_the_parser() {
    fuzz("noise", rounds(3000), noise, check_any);
}

#[test]
fn random_tokens_never_crash_the_parser() {
    fuzz("soup", rounds(3000), soup, check_any);
}

#[test]
fn edited_programs_never_crash_the_parser() {
    let corpus = corpus();
    fuzz(
        "mutate",
        rounds(3000),
        |seed| mutate(seed, &corpus),
        check_any,
    );
}

#[test]
fn random_characters_never_crash_the_checker() {
    fuzz("noise", rounds(300), noise, check_types);
}

#[test]
fn random_tokens_never_crash_the_checker() {
    fuzz("soup", rounds(400), soup, check_types);
}

/// Edited programs are the hardest input for the checker: mostly right,
/// wrong in a few places. Whatever they import is another edited program.
#[test]
fn edited_programs_never_crash_the_checker() {
    let corpus = corpus();
    fuzz(
        "mutate",
        rounds(600),
        |seed| mutate(seed, &corpus),
        |text| {
            let load = |name: &str| {
                let seed = name.bytes().fold(text.len() as u64, |h, b| {
                    h.wrapping_mul(31).wrapping_add(u64::from(b))
                });
                Some((name.to_string(), mutate(seed, &corpus)))
            };
            check_types_with(text, &load);
        },
    );
}

/// The interactive session splits, wraps and renumbers what it is given;
/// none of that may crash, whatever the text. Statements are checked but not
/// run: an edited program may well loop forever.
fn check_session(text: &str) {
    let mut session = tarn::repl::Repl::new(Vec::new(), false);
    session.dry_run = true;
    let mut input = String::new();
    for line in text.lines().take(40) {
        input += line;
        input += "\n";
        if !line.trim().is_empty() && tarn::repl::Repl::wants_more(&input) {
            continue;
        }
        let reply = session.eval(&input);
        assert!(!reply.err.contains("internal error"), "{}", reply.err);
        let one_line: String = line.chars().filter(|c| *c != '\n').collect();
        session.eval(&format!(":type {one_line}"));
        input.clear();
    }
    session.eval(&input);
    session.eval(":vars");
}

#[test]
fn random_tokens_never_crash_the_session() {
    fuzz("soup", rounds(40), soup, check_session);
}

#[test]
fn edited_programs_never_crash_the_session() {
    let corpus = corpus();
    fuzz(
        "mutate",
        rounds(60),
        |seed| mutate(seed, &corpus),
        check_session,
    );
}

#[test]
fn deep_nesting_is_an_error_not_a_crash() {
    let cases: Vec<(&str, &str, &str)> = vec![
        ("(", "1", ")"),
        ("[", "1", "]"),
        ("f(", "1", ")"),
        ("-", "1", ""),
        ("not ", "a", ""),
        ("fn() => ", "1", ""),
        ("if a { ", "1", " }"),
        ("match a { _ => ", "1", " }"),
        ("x[", "1", "]"),
        ("\"{", "1", "}\""),
    ];
    for (open, middle, close) in cases {
        for depth in [10, 99, 100, 101, 1000, 50_000] {
            let text = format!(
                "fn main() {{\n  let x = {}{middle}{}\n}}\n",
                open.repeat(depth),
                close.repeat(depth)
            );
            check_any(&text);
            let parsed = parser::parse(FileId(0), &text);
            if depth >= 1000 {
                assert!(
                    !parsed.errors.is_empty(),
                    "{open} nested {depth} deep was accepted"
                );
                assert!(
                    parsed.errors.len() <= 2,
                    "{open} nested {depth} deep: {} errors",
                    parsed.errors.len()
                );
            }
            if depth <= 10 {
                assert!(
                    parsed.errors.is_empty(),
                    "{open} nested {depth} deep: {:?}",
                    parsed.errors[0].message
                );
            }
        }
    }
    for (open, close) in [("List[", "]"), ("(Int, ", ")"), ("fn() -> ", "")] {
        let text = format!(
            "fn f(a: {}Int{}) {{}}\n",
            open.repeat(5000),
            close.repeat(5000)
        );
        check_any(&text);
        assert!(!parser::parse(FileId(0), &text).errors.is_empty());
    }
    let text = format!(
        "fn f() {{\n  let {}x{} = y\n}}\n",
        "Some(".repeat(5000),
        ")".repeat(5000)
    );
    check_any(&text);
    assert!(!parser::parse(FileId(0), &text).errors.is_empty());
}

#[test]
fn generated_programs_parse_and_format() {
    fuzz("generated", rounds(400), programs::program, |text| {
        let mut map = SourceMap::new();
        let file = map.add("generated.tarn", text.to_string());
        let parsed = parser::parse(file, text);
        assert!(
            parsed.errors.is_empty(),
            "the generator made a program the parser rejects:\n{}",
            diag::render_all(&parsed.errors, &map, false)
        );
        check_formatting(text);
    });
}

/// The generator knows the grammar, not the types: nearly all of its
/// programs have type errors, and plenty of them.
#[test]
fn generated_programs_never_crash_the_checker() {
    fuzz("generated", rounds(60), programs::program, check_types);
}

/// Long lines must be broken, unless they hold something that cannot be:
/// a long string, a comment, or a single long name.
#[test]
fn generated_programs_stay_within_the_line_width() {
    let (long, total) = tarn::stack::with_deep_stack(|| {
        let mut long = 0u64;
        let mut total = 0u64;
        for seed in 0..rounds(300) {
            let text = programs::program(seed);
            let out = fmt::format_source(&text).expect("generated programs parse");
            for line in out.lines() {
                total += 1;
                if line.chars().count() > fmt::WIDTH && !line.contains('"') && !line.contains("//")
                {
                    long += 1;
                }
            }
        }
        (long, total)
    });
    // A few lines cannot be broken (a `for` header, a pattern, a type), but
    // they must stay rare.
    assert!(
        long * 200 <= total,
        "{long} of {total} lines are longer than {} columns",
        fmt::WIDTH
    );
}
