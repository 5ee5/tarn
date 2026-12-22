# Progress

| Phase | What | Status |
|---|---|---|
| 1 | DESIGN.md, SPEC.md, 15 example programs | done, awaiting review |
| 2 | Lexer, parser, formatter | not started |
| 3 | Type checker, diagnostics, 60+ error snapshots | not started |
| 4 | Interpreter, `run`, `repl`, `test` | not started |
| 5 | Native backend (Cranelift) and runtime | not started |
| 6 | Standard library | not started |
| 7 | grep, JSON formatter, Lox interpreter in Tarn | not started |
| 8 | Language server, tree-sitter grammar | not started |
| 9 | AetherOS target, boot in QEMU | not started |
| – | Fuzzing, leak checks, benchmarks | not started |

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

## Open points for review

- Hello world needs a parameter: `fn main(w: World) { w.out.print("hi") }`.
- No traits; `==`, `<`, hashing and `str` are structural for every type.
- Closures cannot capture `var` bindings.
- Struct fields are private to their module unless marked `pub`.
- `Str` indexing yields bytes, and there is no character type.
