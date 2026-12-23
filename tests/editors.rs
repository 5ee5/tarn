//! The editor support in `editors/`, tried in a real editor.
//!
//! These tests need a C compiler and Neovim 0.11 or later. Where one of them
//! is missing they say so (`support/skip.rs`: a `SKIPPED` line in the output,
//! or a failure if `TARN_MUST_RUN` names `editors`) and pass: the grammar and
//! the Neovim setup cannot be checked there. Everything about the language
//! server that needs no editor is in `tests/lsp.rs`.

mod support;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use support::tarn_files;
use tarn::parser;
use tarn::source::FileId;

const GRAMMAR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/editors/tree-sitter-tarn");

fn have(program: &str, flag: &str) -> bool {
    Command::new(program)
        .arg(flag)
        .output()
        .is_ok_and(|o| o.status.success())
}

/// A scratch directory laid out as a Neovim runtime directory: the parser
/// built from the generated C, the queries, and the plugin. `None` if the
/// tools to build it are not here.
fn site(name: &str, test: &str) -> Option<PathBuf> {
    if !have("nvim", "--version") || !have("cc", "--version") {
        support::skip::skip("editors", test, "`nvim` (0.11 or later) and `cc`");
        return None;
    }
    let site = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("editors-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&site);
    for dir in ["parser", "queries/tarn", "plugin", "home"] {
        std::fs::create_dir_all(site.join(dir)).expect("a scratch directory");
    }
    let built = Command::new("cc")
        .args(["-shared", "-fPIC", "-O0", "-I"])
        .arg(format!("{GRAMMAR}/src"))
        .arg(format!("{GRAMMAR}/src/parser.c"))
        .arg(format!("{GRAMMAR}/src/scanner.c"))
        .arg("-o")
        .arg(site.join("parser/tarn.so"))
        .output()
        .expect("cc runs");
    assert!(
        built.status.success(),
        "the grammar does not compile:\n{}",
        String::from_utf8_lossy(&built.stderr)
    );
    for query in ["highlights.scm", "locals.scm", "indents.scm"] {
        std::fs::copy(
            format!("{GRAMMAR}/queries/{query}"),
            site.join("queries/tarn").join(query),
        )
        .expect("the query is copied");
    }
    std::fs::copy(
        concat!(env!("CARGO_MANIFEST_DIR"), "/editors/nvim/tarn.lua"),
        site.join("plugin/tarn.lua"),
    )
    .expect("the plugin is copied");
    Some(site)
}

/// Runs Neovim without a screen and without the user's own configuration,
/// with `site` as an extra runtime directory, on a script.
fn nvim(site: &Path, script: &str, env: &[(&str, &Path)]) {
    let home = site.join("home");
    let mut command = Command::new("nvim");
    command
        .args(["--headless", "--clean", "-i", "NONE", "-n"])
        .arg("--cmd")
        .arg(format!("set rtp^={}", site.display()))
        .arg("--cmd")
        .arg(format!(
            "let g:tarn_command = '{}'",
            env!("CARGO_BIN_EXE_tarn")
        ))
        .arg("-S")
        .arg(format!(
            "{}/tests/editors/{script}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .env("XDG_CONFIG_HOME", &home)
        .env("XDG_DATA_HOME", &home)
        .env("XDG_STATE_HOME", &home)
        .env("XDG_CACHE_HOME", &home);
    for (name, value) in env {
        command.env(name, value);
    }
    let output = command.output().expect("nvim runs");
    assert!(
        output.status.success(),
        "nvim failed:\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

/// How often `word` occurs in `text` as a whole word followed by `after`.
fn occurrences(text: &str, word: &str, after: &str) -> usize {
    let needle = format!("{word}{after}");
    text.match_indices(&needle)
        .filter(|(i, _)| {
            !text[..*i]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric())
        })
        .count()
}

/// The grammar is written by hand from the specification, as the compiler's
/// parser is. Here every Tarn file in the repository goes through both, and
/// they must find the same things in it: as many statements, calls,
/// operators, match arms and so on. A newline that one of them counts and
/// the other does not changes the number of statements.
#[test]
fn the_grammar_and_the_compiler_see_the_same_programs() {
    let Some(site) = site(
        "grammar",
        "the_grammar_and_the_compiler_see_the_same_programs",
    ) else {
        return;
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    for dir in [
        "examples",
        "std",
        "apps",
        "tests/run",
        "tests/std",
        "tests/fmt",
    ] {
        files.extend(tarn_files(&root.join(dir)));
    }
    assert!(files.len() > 100, "only {} files found", files.len());
    let list = site.join("files.txt");
    let report = site.join("report.txt");
    let names: Vec<String> = files.iter().map(|f| f.display().to_string()).collect();
    std::fs::write(&list, names.join("\n") + "\n").expect("the list is written");
    nvim(
        &site,
        "grammar.lua",
        &[("TARN_FILES", &list), ("TARN_REPORT", &report)],
    );
    let report = std::fs::read_to_string(&report).expect("the script wrote a report");
    let mut seen = 0;
    let mut statements = 0;
    for line in report.lines() {
        let fields: Vec<&str> = line.split('\t').collect();
        assert_eq!(fields.len(), 3, "{line}");
        let (path, state) = (fields[0], fields[1]);
        let counts: BTreeMap<&str, usize> = fields[2]
            .split(' ')
            .filter_map(|p| p.split_once('='))
            .map(|(k, n)| (k, n.parse().expect("a number")))
            .collect();
        let of = |kinds: &[&str]| -> usize {
            kinds
                .iter()
                .map(|k| counts.get(k).copied().unwrap_or(0))
                .sum()
        };
        let source = std::fs::read_to_string(path).expect("the file is read");
        let parsed = parser::parse(FileId(0), &source);
        assert!(parsed.errors.is_empty(), "{path} has syntax errors");
        assert_eq!(state, "ok", "{path}: the grammar finds errors");
        let tree = format!("{:?}", parsed.module);
        // String literals are part of the tree's text; a program that
        // talks about syntax trees would be miscounted. None does.
        let ours = |word: &str, after: &str| occurrences(&tree, word, after);
        for (what, compiler, grammar) in [
            ("statements", ours("Stmt", " {"), of(&["statements"])),
            ("calls", ours("Call", " {"), of(&["call_expression"])),
            (
                "binary operators",
                ours("Binary", " {"),
                of(&["binary_expression"]),
            ),
            (
                "unary operators",
                ours("Unary", " {"),
                of(&["unary_expression"]),
            ),
            (
                "field accesses",
                ours("Field", " {") + ours("TupleField", " {"),
                of(&["field_expression"]),
            ),
            ("indexings", ours("Index", " {"), of(&["index_expression"])),
            ("`?`", ours("Try", "("), of(&["try_expression"])),
            ("ifs", ours("If", " {"), of(&["if_expression"])),
            ("matches", ours("Match", " {"), of(&["match_expression"])),
            ("match arms", ours("Arm", " {"), of(&["match_arm"])),
            ("lambdas", ours("Lambda", " {"), of(&["lambda"])),
            (
                "lets",
                ours("Let", " {"),
                of(&["let_statement", "let_condition"]),
            ),
            ("vars", ours("Var", " {"), of(&["var_statement"])),
            ("assignments", ours("Assign", " {"), of(&["assignment"])),
            ("whiles", ours("While", " {"), of(&["while_statement"])),
            ("fors", ours("For", " {"), of(&["for_statement"])),
            ("returns", ours("Return", "("), of(&["return_statement"])),
            ("asserts", ours("Assert", " {"), of(&["assert_statement"])),
            (
                "functions",
                ours("FnDecl", " {"),
                of(&["function_declaration"]),
            ),
            (
                "structs",
                ours("StructDecl", " {"),
                of(&["struct_declaration"]),
            ),
            ("enums", ours("EnumDecl", " {"), of(&["enum_declaration"])),
            (
                "constants",
                ours("ConstDecl", " {"),
                of(&["constant_declaration"]),
            ),
            ("tests", ours("TestDecl", " {"), of(&["test_declaration"])),
            ("imports", ours("UseDecl", " {"), of(&["use_declaration"])),
            (
                "fields",
                ours("FieldDecl", " {"),
                of(&["field_declaration"]),
            ),
            ("variants", ours("VariantDecl", " {"), of(&["variant"])),
        ] {
            assert_eq!(
                compiler, grammar,
                "{path}: the compiler finds {compiler} {what}, the grammar {grammar}"
            );
        }
        statements += of(&["statements"]);
        seen += 1;
    }
    assert_eq!(seen, files.len(), "{report}");
    assert!(statements > 4000, "only {statements} statements compared");
}

/// Neovim with `editors/nvim/tarn.lua` as its only plugin opens a Tarn
/// file: the file type is known, the code is coloured, and the language
/// server reports, explains, finds and formats.
#[test]
fn neovim_colours_checks_and_formats_a_file() {
    let Some(site) = site("session", "neovim_colours_checks_and_formats_a_file") else {
        return;
    };
    let file = site.join("home/main.tarn");
    std::fs::write(
        &file,
        "// Doubles a number.\nfn double(n: Int) -> Int => n * 2\n\nfn main(w: World) {\n  let answer = double(21)\n  w.out.print(\"it is {answer}\" + answer)\n}\n",
    )
    .expect("the file is written");
    let report = site.join("session.txt");
    nvim(
        &site,
        "session.lua",
        &[("TARN_FILE", &file), ("TARN_REPORT", &report)],
    );
    let report = std::fs::read_to_string(&report).expect("the script wrote a report");
    let expected = "\
filetype: tarn
commentstring: // %s
highlighter: true
colour of comment: spell
colour of fn: keyword.function
colour of double: function
colour of n: variable.parameter
colour of Int: type.builtin
colour of 2: number
colour of w: variable.parameter
colour of let: keyword
colour of call: function.call
colour of print: function.method.call
colour of string: string
colour of interpolation brace: punctuation.special
colour of interpolated name: variable
server attached: true
diagnostics arrived: true
diagnostic 5:14-5:39 `+` needs two values of the same type | `Str` on the left, `Int` on the right | help: to build text, put the values in a string: `\"{a}{b}\"`, or convert with `str(...)`
hover: ```tarn | fn double(n: Int) -> Int | ``` |  | Doubles a number.
definition: main.tarn 1:3
diagnostics cleared: true
line 6 after formatting:   w.out.print(\"it is {answer}\")
";
    assert_eq!(report, expected);
}
