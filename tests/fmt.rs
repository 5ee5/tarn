//! Formatter tests.
//!
//! Each `tests/fmt/NAME.tarn` is formatted and compared with
//! `tests/fmt/NAME.out`. Set `TARN_BLESS=1` to rewrite the `.out` files.
//! For every case the test also checks the two properties that matter:
//! formatting the output again changes nothing, and the output parses to the
//! same tree as the input.

use std::path::PathBuf;

use tarn::fmt;
use tarn::parser;
use tarn::source::FileId;

/// The syntax tree as text, with positions left out.
fn tree(text: &str) -> String {
    let parsed = parser::parse(FileId(0), text);
    assert!(
        parsed.errors.is_empty(),
        "does not parse: {:?}\n{text}",
        parsed.errors
    );
    format!("{:?}", parsed.module.items)
}

fn comments(text: &str) -> Vec<String> {
    parser::parse(FileId(0), text)
        .module
        .comments
        .into_iter()
        .map(|c| c.text)
        .collect()
}

#[test]
fn formatter_cases() {
    let bless = std::env::var_os("TARN_BLESS").is_some();
    let mut cases: Vec<PathBuf> = std::fs::read_dir("tests/fmt")
        .expect("tests/fmt")
        .map(|e| e.expect("entry").path())
        .filter(|p| p.extension().is_some_and(|e| e == "tarn"))
        .collect();
    cases.sort();
    assert!(!cases.is_empty());
    let mut failures = Vec::new();
    for case in cases {
        let input = std::fs::read_to_string(&case).expect("read");
        let output = fmt::format_source(&input)
            .unwrap_or_else(|e| panic!("{} does not parse: {e:?}", case.display()));
        let expected_path = case.with_extension("out");
        if bless {
            std::fs::write(&expected_path, &output).expect("write");
        }
        let expected = std::fs::read_to_string(&expected_path).unwrap_or_default();
        if output != expected {
            failures.push(format!(
                "{}: output differs from {}\n--- got ---\n{output}",
                case.display(),
                expected_path.display()
            ));
            continue;
        }
        let again = fmt::format_source(&output).expect("formatted output parses");
        if again != output {
            failures.push(format!(
                "{}: formatting twice changes the text\n{again}",
                case.display()
            ));
        }
        if tree(&input) != tree(&output) {
            failures.push(format!(
                "{}: formatting changed the syntax tree",
                case.display()
            ));
        }
        if comments(&input) != comments(&output) {
            failures.push(format!(
                "{}: formatting lost or reordered comments",
                case.display()
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

fn check(input: &str, expected: &str) {
    let output = fmt::format_source(input).expect("parses");
    assert_eq!(output, expected, "input:\n{input}");
    assert_eq!(
        fmt::format_source(&output).expect("parses"),
        output,
        "not idempotent"
    );
}

#[test]
fn empty_file_stays_empty() {
    check("", "");
    check("\n\n\n", "");
    check("// only a comment", "// only a comment\n");
}

#[test]
fn blank_lines_are_capped_at_one() {
    check("fn f() {\n  a\n\n\n\n  b\n}\n", "fn f() {\n  a\n\n  b\n}\n");
    check("fn f() {\n\n  a\n\n}\n", "fn f() {\n  a\n}\n");
}

#[test]
fn items_get_a_blank_line_between_them() {
    check("fn a() {}\nfn b() {}\n", "fn a() {}\n\nfn b() {}\n");
    check("use a\nuse b\nfn f() {}\n", "use a\nuse b\n\nfn f() {}\n");
    check("fn a() => 1\nfn b() => 2\n", "fn a() => 1\nfn b() => 2\n");
    check(
        "let a = 1\nlet b = 2\n\n\nlet c = 3\n",
        "let a = 1\nlet b = 2\n\nlet c = 3\n",
    );
}

#[test]
fn a_comment_stays_with_the_item_below_it() {
    check(
        "fn a() {}\n// about b\nfn b() {}\n",
        "fn a() {}\n\n// about b\nfn b() {}\n",
    );
    check(
        "fn a() {}\n// about a\n\nfn b() {}\n",
        "fn a() {}\n// about a\n\nfn b() {}\n",
    );
}

#[test]
fn a_list_written_one_per_line_stays_that_way() {
    check("let a = [\n  1,\n  2\n]\n", "let a = [\n  1,\n  2,\n]\n");
    check("let a = [1,\n  2]\n", "let a = [1, 2]\n");
    check("let a = [\n  \"k\": 1]\n", "let a = [\n  \"k\": 1,\n]\n");
    // The list keeps its shape without disturbing what is around it.
    check(
        "let a = f(x, [\n  1,\n  2\n], y)\n",
        "let a = f(x, [\n  1,\n  2,\n], y)\n",
    );
}

#[test]
fn other_line_breaks_in_the_source_do_not_matter() {
    check("let a = f(\n  1,\n  2,\n)\n", "let a = f(1, 2)\n");
    check("let a = x\n  .y()\n  .z()\n", "let a = x.y().z()\n");
    check("let a = (\n  1,\n  2,\n)\n", "let a = (1, 2)\n");
    check("let a = b +\n  c\n", "let a = b + c\n");
}

#[test]
fn optional_function_types_keep_their_parentheses() {
    check(
        "fn f(a: (fn() -> Int)?, b: fn() -> Int?) {}\n",
        "fn f(a: (fn() -> Int)?, b: fn() -> Int?) {}\n",
    );
}

#[test]
fn subtraction_never_starts_a_line() {
    let long = "let x = aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa - bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb + cccccccccccccccccccccccccccccccccc\n";
    let out = fmt::format_source(long).expect("parses");
    for line in out.lines() {
        assert!(!line.trim_start().starts_with('-'), "{out}");
    }
    assert_eq!(fmt::format_source(&out).expect("parses"), out);
}

#[test]
fn syntax_errors_are_returned_not_formatted() {
    assert!(fmt::format_source("fn f( {").is_err());
}

/// Found by fuzzing: `1 .5` is element 5 of the value 1, and printing it as
/// `1.5` would turn it into a number.
#[test]
fn an_integer_before_a_tuple_index_keeps_its_space() {
    check("fn f() {\n  e = 1\t.5\n}\n", "fn f() {\n  e = 1 .5\n}\n");
    check("fn f() {\n  e = x.0.1\n}\n", "fn f() {\n  e = x.0.1\n}\n");
}

/// Found by fuzzing: a comment between the dot and the name used to move
/// into the argument list, where the next run laid it out differently.
#[test]
fn a_comment_before_a_method_name_stays_before_it() {
    let want = "fn f() {\n  w // why\n    .t(\"\")\n}\n";
    check("fn f() {\n  w. // why\n  t(\"\")\n}\n", want);
    check(want, want);
    check("fn f() {\n  w // why\n  .t(\"\")\n}\n", want);
}
