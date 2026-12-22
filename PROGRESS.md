# Progress

| Phase | What | Status |
|---|---|---|
| 1 | DESIGN.md, SPEC.md, 15 example programs | done (e89fbe4) |
| 2 | Lexer, parser, formatter | done |
| 3 | Type checker, diagnostics, 60+ error snapshots | not started |
| 4 | Interpreter, `run`, `repl`, `test` | not started |
| 5 | Native backend (Cranelift) and runtime | not started |
| 6 | Standard library | not started |
| 7 | grep, JSON formatter, Lox interpreter in Tarn | not started |
| 8 | Language server, tree-sitter grammar | not started |
| 9 | AetherOS target, boot in QEMU | not started |
| – | Fuzzing, leak checks, benchmarks | parser and formatter fuzzing done; the rest not started |

## Log

**Phase 1 (2026-12-22).** Wrote docs/DESIGN.md (three candidate ideas compared, "the world
is a value" chosen), docs/SPEC.md (lexical rules, full grammar, semantics, standard
library surface, toolchain) and 15 example programs in `examples/` (one of them,
`modules/`, is three files). No code exists yet, so the examples have not been run; they
were checked by hand against the grammar. They become test programs in phase 4, with
recorded expected output.

Environment: Rust 1.100.1, gcc, clang, nasm, ld, qemu-system-x86_64 and node are
installed; crates.io is reachable. `../aetheros` was already cloned and is clean at
9e3a5cc. Missing tools and their replacements are in DECISIONS.md (D15).

Paused after this phase at the user's request, for a review of DESIGN.md and SPEC.md.

**Phase 2 (2026-12-22).** The crate `tarn` (library plus the `tarn` binary, no
dependencies) now has:

- `src/source.rs`, `src/diag.rs`: source map, spans, and diagnostics that show the source
  line, mark the exact columns, and carry notes and a suggested fix. Long lines are shown
  as a window around the mark.
- `src/lexer.rs`: hand-written lexer, including nested string interpolation and the
  newline rules of SPEC 1.6.
- `src/ast.rs`, `src/parser.rs`: syntax tree and hand-written recursive-descent parser
  with error recovery. The whole grammar of SPEC 2 is covered.
- `src/fmt.rs`: the formatter (SPEC 15.1).
- `src/stack.rs`: runs the compiler on a 64 MiB stack (D20).
- `src/main.rs`: `tarn fmt [--check] PATH...`, `tarn fmt -` and `tarn check PATH...`.
  `check` reports syntax errors only until the type checker exists (phase 3). `run`,
  `build`, `test`, `repl` and `lsp` answer "not available yet".

Tests (`cargo test`, 66 tests, about 15 seconds in a debug build):

- Unit tests for the lexer, the diagnostics renderer, the source map and the deep stack.
- `tests/parser.rs`: precedence and associativity of every operator level, the newline
  rules, and recovery (functions after a broken one are still parsed; one bad statement
  gives one error).
- `tests/diagnostics.rs`: 62 syntax-error snapshots in `tests/errors/syntax/`. One of
  them, `many_errors.tarn`, has six independent mistakes and must report exactly six.
- `tests/fmt.rs`: expected output for three hand-written files, and for every case:
  formatting twice changes nothing, the syntax tree is unchanged, no comment is lost.
- `tests/examples.rs`: all 17 example files parse and are already in standard style.
- `tests/cli.rs`: exit codes and file handling of the binary.
- `tests/fuzz.rs`: random characters, random tokens and randomly edited copies of every
  `.tarn` file in the repository must not crash or hang the parser, and every reported
  span must lie inside the file. Random programs that are valid by the grammar
  (`tests/support/programs.rs`) must parse, and must come out of the formatter with the
  same tree, the same comments, and unchanged by a second run.

What the tests found, all fixed:

1. Stack overflow: 100 levels of nesting did not fit in a 2 MiB test thread (D20).
2. The formatter took exponential time on nested `if` expressions, because it laid each
   one out twice. It now lays each piece out once.
3. Formatting twice was not the same as formatting once, for two reasons: a list broken
   by the author was treated like any forced break (D22), and a comment after the last
   parameter was moved into the function body (D23).
4. Several mistakes produced two messages instead of one (D18), and a file full of
   keywords from other languages reported only the first of them.

Longest fuzz run so far, in a release build: 36 000 inputs for each of the three crash
tests and 18 000 generated programs, with no failure. `TARN_FUZZ=12 cargo test --release
--test fuzz` repeats it.

Changes to SPEC.md in this phase: parentheses around a type (grammar and a note), two
notes on `Name[` and on `->` in lambdas, the new section 15.1 on the standard style, and
the nesting limits in section 16. The formatter reflowed two over-long lines in
`examples/bank.tarn` and `examples/calc.tarn` and one comment in
`examples/modules/inventory.tarn`.

Left for phase 3, because they are not syntax errors: `let Total = 1` (an upper-case name
in a pattern is a variant), `null`/`nil`, and a line that ends in `.` (it continues on the
next line by SPEC 1.6). Each needs a good message from the type checker.

Known weak spots:

- A comment in the middle of an expression is kept in place and the result is stable, but
  the layout around it can be ugly.
- A `for` header, a pattern or a type is never broken, so such a line can exceed 100
  columns.
- The error snapshots cover syntax only. The 60 required for phase 3 are type errors and
  are still to be written.

## Open points for review

- Hello world needs a parameter: `fn main(w: World) { w.out.print("hi") }`.
- No traits; `==`, `<`, hashing and `str` are structural for every type.
- Closures cannot capture `var` bindings.
- Struct fields are private to their module unless marked `pub`.
- `Str` indexing yields bytes, and there is no character type.
