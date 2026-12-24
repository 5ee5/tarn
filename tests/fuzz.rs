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

use support::{Rng, fuzz, generic, large, matches, programs, rounds, tarn_files, verify};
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

/// The most bytes of one diagnostic of the checker, drawn: a type in it is
/// shown in a text of bounded length, however large or deep it is (SPEC
/// 16), and a line of the source is shown in part where it is long.
const LONGEST_DIAGNOSTIC: usize = 8_000;

/// The type checker must accept any text: it reports errors with positions
/// inside the files, each of them in a few lines, and what it accepts is
/// complete enough to run. `load` supplies the modules that the text
/// imports.
fn check_types_with(text: &str, load: check::Loader) {
    let mut map = SourceMap::new();
    let mut checked = check::check(&mut map, "fuzz.tarn", text, load);
    for d in &checked.diags {
        assert!(!d.message.is_empty());
        let one = diag::render_all(std::slice::from_ref(d), &map, false);
        assert!(
            one.len() <= LONGEST_DIAGNOSTIC,
            "a diagnostic of {} bytes, which begins:\n{}",
            one.len(),
            one.chars().take(1_500).collect::<String>()
        );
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

/// Generic functions that call each other, and generic types that contain
/// each other, with type arguments made of their own parameters. Some such
/// families need endlessly many instances (SPEC 5.7). Whether one does is
/// found here by making instances until the types are deeper than a finite
/// family could make them; the checker must come to the same verdict by its
/// rule, and what it accepts the native backend must be able to compile.
#[test]
fn generic_recursion_is_refused_exactly_when_it_is_endless() {
    let message = "with a type that grows every time";
    let counts = std::sync::Mutex::new((0u64, 0u64));
    fuzz(
        "generic recursion",
        rounds(300),
        |seed| {
            let family = generic::Family::random(&mut Rng::new(seed));
            let endless = family.endless();
            format!("// endless: {endless}\n{}", family.program(!endless))
        },
        |text| {
            // A shrunk input has lost its first line, or its meaning.
            let Some(endless) = text
                .strip_prefix("// endless: ")
                .and_then(|rest| rest.split_once('\n'))
                .and_then(|(word, _)| word.parse::<bool>().ok())
            else {
                return;
            };
            let mut map = SourceMap::new();
            let checked = check::check(&mut map, "family.tarn", text, &|_| None);
            let rendered = diag::render_all(&checked.diags, &map, false);
            let refused = checked.diags.iter().any(|d| d.message.contains(message));
            assert_eq!(
                refused, endless,
                "the checker and the instances made by hand disagree:\n{rendered}"
            );
            if endless {
                assert!(
                    checked.diags.iter().all(|d| d.message.contains(message)),
                    "an endless family has other errors too:\n{rendered}"
                );
                counts.lock().unwrap().0 += 1;
            } else {
                assert!(
                    rendered.is_empty(),
                    "a finite family has errors:\n{rendered}"
                );
                tarn::native::compile(
                    &checked.program,
                    &map,
                    checked.root_file,
                    tarn::native::Mode::Program,
                    &tarn::native::Target::Linux,
                )
                .expect("a finite family compiles");
                counts.lock().unwrap().1 += 1;
            }
        },
    );
    // The test is worth something only if both kinds come up.
    let (endless, finite) = *counts.lock().unwrap();
    assert!(
        endless * 5 >= finite && finite * 5 >= endless,
        "{endless} endless families and {finite} finite ones"
    );
}

/// A type may have 10,000 parts (SPEC 16), and it gets there without any
/// recursion, by bindings that are each made of the one before. The
/// generator counts the parts of every type it makes; the checker must
/// accept the program if none is too large, and otherwise have one error,
/// for a type of the size that the generator found, and say so shortly. The
/// watchdog of `fuzz` sees to it that it does not take long either: the
/// last type of some of these programs would have millions of parts.
#[test]
fn a_type_is_too_large_exactly_when_it_has_too_many_parts() {
    let counts = std::sync::Mutex::new((0u64, 0u64));
    fuzz(
        "large types",
        rounds(300),
        |seed| {
            let (text, over) = large::chain(&mut Rng::new(seed));
            let over: Vec<String> = over.iter().map(|n| n.to_string()).collect();
            format!("// too large: {}\n{text}", over.join(" "))
        },
        |text| {
            // A shrunk input has lost its first line, or its meaning.
            let Some((over, _)) = text
                .strip_prefix("// too large:")
                .and_then(|rest| rest.split_once('\n'))
            else {
                return;
            };
            let over: Vec<usize> = over
                .split_whitespace()
                .filter_map(|n| n.parse().ok())
                .collect();
            let mut map = SourceMap::new();
            let mut checked = check::check(&mut map, "chain.tarn", text, &|_| None);
            let rendered = diag::render_all(&checked.diags, &map, false);
            if over.is_empty() {
                assert!(
                    rendered.is_empty(),
                    "no type is too large, but there are errors:\n{rendered}"
                );
                verify(&mut checked.program).expect("a checked program is complete");
                counts.lock().unwrap().0 += 1;
                return;
            }
            assert_eq!(
                checked.diags.len(),
                1,
                "one type is the first that is too large:\n{rendered}"
            );
            assert!(checked.diags[0].message.contains("too large"), "{rendered}");
            let named = over.iter().any(|n| {
                if *n > 1_000_000 {
                    rendered.contains(" more than 1000000 parts, and a type may have 10000")
                } else {
                    rendered.contains(&format!(" {n} parts, and a type may have 10000"))
                }
            });
            assert!(
                named,
                "the type that is too large has one of {over:?} parts:\n{rendered}"
            );
            assert!(rendered.len() < 2_500, "{} bytes", rendered.len());
            counts.lock().unwrap().1 += 1;
        },
    );
    // The test is worth something only if both kinds come up.
    let (fine, too_large) = *counts.lock().unwrap();
    assert!(
        fine * 4 >= too_large && too_large * 4 >= fine,
        "{fine} programs without a type that is too large and {too_large} with one"
    );
}

/// What the checker says about a `match` is what trying every value says
/// (SPEC 7.5 and 8): the arms that cannot be reached are those that no
/// value reaches, a `match` covers every case exactly when no value is
/// left over, and the pattern that is named as not matched matches values
/// that are left over and no others. The method has shortcuts, for a row
/// that matches everything and for constructors that leave the same rows;
/// the watchdog of `fuzz` sees to it that it is not slow either. What
/// "every value" is for numbers, strings and types without values is said
/// in `support/matches.rs`.
#[test]
fn a_match_is_judged_as_trying_every_value_would_judge_it() {
    let counts = std::sync::Mutex::new((0u64, 0u64, 0u64));
    fuzz(
        "matches",
        rounds(600),
        |seed| {
            let found = matches::Match::random(&mut Rng::new(seed));
            format!("// seed {seed}\n{}", found.text())
        },
        |text| {
            if let Some((covered, reached)) = judge_match(text) {
                let mut counts = counts.lock().unwrap();
                match covered {
                    true => counts.0 += 1,
                    false => counts.1 += 1,
                }
                if !reached {
                    counts.2 += 1;
                }
            }
        },
    );
    // The test is worth something only if every kind comes up.
    let (covered, not_covered, unreachable) = *counts.lock().unwrap();
    assert!(
        covered * 8 >= not_covered && not_covered * 8 >= covered && unreachable * 8 >= covered,
        "{covered} covered, {not_covered} not, {unreachable} with an arm that is not reached"
    );
}

/// Compares what the checker says about a random `match`, in a program
/// that begins with the line of its seed, with what trying every value
/// says. Whether the `match` covers every case, and whether every arm of
/// it is reached; nothing for a text that is not such a program.
fn judge_match(text: &str) -> Option<(bool, bool)> {
    // A shrunk input has lost its first line, or its meaning.
    let seed = text
        .strip_prefix("// seed ")
        .and_then(|rest| rest.split_once('\n'))
        .and_then(|(seed, _)| seed.parse::<u64>().ok())?;
    let found = matches::Match::random(&mut Rng::new(seed));
    if text != format!("// seed {seed}\n{}", found.text()) {
        return None;
    }
    let (unreachable, left) = found.verdict();
    let mut map = SourceMap::new();
    let checked = check::check(&mut map, "match.tarn", text, &|_| None);
    let rendered = diag::render_all(&checked.diags, &map, false);

    // The line after each message is ` --> match.tarn:LINE:COLUMN`.
    let mut said: Vec<usize> = Vec::new();
    let mut missing: Vec<String> = Vec::new();
    for d in &checked.diags {
        let one = diag::render_all(std::slice::from_ref(d), &map, false);
        assert!(one.len() <= LONGEST_DIAGNOSTIC, "{} bytes", one.len());
        if d.message == "this arm can never be reached" {
            let line = one
                .split("match.tarn:")
                .nth(1)
                .and_then(|rest| rest.split(':').next())
                .and_then(|line| line.parse::<usize>().ok())
                .expect("a line");
            // The file has one line before the program.
            said.push(line - 1 - matches::Match::first_arm());
        } else if d.message == "this `match` does not cover every case" {
            let named = one
                .split_once("add an arm for it (`")
                .and_then(|(_, rest)| rest.split_once(" => ...`)"))
                .map(|(pattern, _)| pattern.to_string());
            // No arm takes a number or a string that none of them names:
            // the message has no pattern for that.
            let any = one.contains("some values of `")
                && one.contains("add a catch-all arm at the end: `_ => ...`");
            missing.push(match named {
                Some(named) => named,
                None if any => "_".to_string(),
                None => panic!("no pattern in:\n{one}"),
            });
        } else {
            panic!("another error:\n{rendered}");
        }
    }
    assert_eq!(
        said, unreachable,
        "the arms that cannot be reached:\n{rendered}"
    );
    if left.is_empty() {
        assert!(missing.is_empty(), "every value is matched:\n{rendered}");
    } else {
        assert_eq!(
            missing.len(),
            1,
            "{} cases are not matched, {:?} for one:\n{rendered}",
            left.len(),
            left[0]
        );
        let pattern = matches::Pattern::parse(&missing[0])
            .unwrap_or_else(|| panic!("`{}` is no pattern", missing[0]))
            .named(&found.kind);
        let cases = found.kind.cases();
        let named: Vec<_> = cases.iter().filter(|v| pattern.stands_for(v)).collect();
        assert!(!named.is_empty(), "`{}` matches nothing", missing[0]);
        for value in named {
            assert!(
                left.contains(value),
                "`{}` is named, and {value:?} is matched by an arm",
                missing[0]
            );
        }
    }
    Some((left.is_empty(), unreachable.is_empty()))
}

/// An editor shows the server every state a text passes through while it is
/// typed, and asks about any place in it. Whatever the text, each request
/// gets an answer, not an error.
#[test]
fn the_language_server_answers_about_edited_programs() {
    use tarn::lsp::Server;
    use tarn::lsp::json::{Json, num, obj, text as string};
    let corpus = corpus();
    fuzz(
        "lsp",
        rounds(400),
        |seed| mutate(seed, &corpus),
        |source| {
            let uri = "file:///tarn-fuzz/main.tarn";
            let doc = || obj([("uri", string(uri))]);
            let mut server = Server::new();
            server.handle(&obj([
                ("jsonrpc", string("2.0")),
                ("id", num(1)),
                ("method", string("initialize")),
                ("params", obj([("rootUri", string("file:///tarn-fuzz"))])),
            ]));
            let published = server.handle(&obj([
                ("jsonrpc", string("2.0")),
                ("method", string("textDocument/didOpen")),
                (
                    "params",
                    obj([(
                        "textDocument",
                        obj([("uri", string(uri)), ("text", string(source))]),
                    )]),
                ),
            ]));
            assert_eq!(published.len(), 1, "diagnostics for the one document");
            let diagnostics = published[0].get("params").get("diagnostics").as_arr();
            // Every range lies in the text: start before end, lines that exist.
            let lines = source.split('\n').count();
            for d in diagnostics {
                let point = |p: &Json| {
                    (
                        p.get("line").as_usize().expect("a line"),
                        p.get("character").as_usize().expect("a character"),
                    )
                };
                let (start, end) = (
                    point(d.get("range").get("start")),
                    point(d.get("range").get("end")),
                );
                assert!(start <= end, "a range runs backwards: {d}");
                assert!(end.0 < lines.max(1), "a range ends after the text: {d}");
                assert!(!d.get("message").as_str().unwrap_or("").is_empty());
            }
            let mut ask = |method: &str, params: Json| {
                let answers = server.handle(&obj([
                    ("jsonrpc", string("2.0")),
                    ("id", num(7)),
                    ("method", string(method)),
                    ("params", params),
                ]));
                assert_eq!(answers.len(), 1, "one answer to `{method}`");
                assert!(
                    answers[0].get("error").is_null(),
                    "`{method}` failed: {}",
                    answers[0]
                );
                let sent = answers[0].to_string();
                assert_eq!(Json::parse(&sent).as_ref(), Ok(&answers[0]));
                answers[0].get("result").clone()
            };
            for (line, content) in source.split('\n').enumerate().take(80) {
                let width = content.encode_utf16().count();
                for character in [0, width / 3, width / 2, width] {
                    let params = obj([
                        ("textDocument", doc()),
                        (
                            "position",
                            obj([("line", num(line)), ("character", num(character))]),
                        ),
                    ]);
                    let hover = ask("textDocument/hover", params.clone());
                    if !hover.is_null() {
                        let value = hover.get("contents").get("value").as_str();
                        assert!(value.is_some_and(|v| v.starts_with("```tarn\n")));
                    }
                    let place = ask("textDocument/definition", params);
                    if !place.is_null() {
                        assert!(place.get("uri").as_str().is_some());
                    }
                }
            }
            ask(
                "textDocument/documentSymbol",
                obj([("textDocument", doc())]),
            );
            let edits = ask("textDocument/formatting", obj([("textDocument", doc())]));
            // If the server formats, it formats as `tarn fmt` does.
            if let Some(edit) = edits.as_arr().first() {
                let formatted = fmt::format_source(source).expect("formatting worked");
                assert_eq!(edit.get("newText").as_str(), Some(formatted.as_str()));
            }
        },
    );
}
