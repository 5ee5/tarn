# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

Tarn is a small, statically typed, compiled language (`.tarn`) and its toolchain, the
single binary `tarn`, written in Rust. `docs/SPEC.md` defines the language, the standard
library and the toolchain; `docs/DESIGN.md` says why.

## Working rules

- **`docs/SPEC.md` is the truth.** If code and spec disagree, decide which is wrong and
  fix that one; a change in behaviour changes the spec in the same commit.
- **Both backends must give the same output, errors and exit status**, byte for byte:
  the interpreter is the reference, machine code is tested against it.
- **Before every commit**, all of these pass:

  ```
  cargo fmt --check
  cargo clippy --all-targets -- -D warnings
  cargo test
  (cd runtime && cargo fmt --check && cargo clippy -- -D warnings && cargo clippy --features aetheros -- -D warnings)
  target/debug/tarn fmt --check examples std tests/std tests/run tests/aetheros apps bench
  target/debug/tarn test tests/std && target/debug/tarn test --native tests/std
  ```

- **Never weaken or delete a test to make it pass.** Recorded expectations are rewritten
  with `TARN_BLESS=1` only after reading the diff.
- Log decisions in `DECISIONS.md` (numbered, with the reason) and progress and known
  gaps in `PROGRESS.md`.
- No `Co-Authored-By` or `Claude-Session` lines in commits.
- Don't push unless asked.
- `../aetheros` is read, never written.

## Commands

```
cargo build                      # target/debug/tarn; build.rs also builds runtime/ twice
cargo test --test programs       # one suite (a file in tests/)
cargo test --test parser NAME    # one test of a suite
```

Most suites run a whole directory inside one `#[test]`, so a single case is run by hand,
from the project root (positions in runtime errors are relative paths):

```
target/debug/tarn run tests/run/basic/NAME.tarn
target/debug/tarn run --native tests/run/basic/NAME.tarn
TARN_LEAKS=1 target/debug/tarn run --native tests/run/basic/NAME.tarn   # reference-count check
target/debug/tarn check tests/errors/types/NAME.tarn                    # one error snapshot
```

- `TARN_FUZZ=N` multiplies the rounds of the randomised tests (`fuzz`, `backends`);
  `TARN_SEED=n` replays a failing seed.
- The `editors` suite (Neovim, a C compiler), the `aetheros` suite (AetherOS sources
  in `../aetheros` or `TARN_AETHEROS`, QEMU, OVMF, `nasm`, `gcc`, `debugfs`) and the
  `ports` suite (`gcc` or `cc`; `python3`, 3.10 or later) pass when their tools are
  missing, with a `SKIPPED suite::test: it needs ...` line in the output of
  `cargo test` (`tests/support/skip.rs`). `TARN_MUST_RUN=all` makes that a failure; CI
  sets it.
- `python3 bench/run.py` times `bench/` against C and Python (`docs/BENCHMARKS.md`).
  `bench/lox.c` and `bench/lox.py` are `apps/lox` written again, and the `ports` suite
  requires all three to print the same: a change to what `apps/lox` prints is made in
  the three of them.

## Architecture

`source` → `lexer` → `parser` (`ast`) → `check` (`hir`) → `interp` **or** `native`.

- `check/` runs in passes over all modules and produces `hir`: names resolved, types
  known, still generic. Both backends run `hir`.
- `interp.rs` walks `hir` and is written to be obviously right. `native/` compiles it
  through Cranelift, one instance of a function per list of type arguments, and links
  the object file with the runtime using `ld`.
- `repl.rs` and `lsp/` have no second implementation of the language: they produce
  ordinary source text and call the same checker.
- `diag.rs` draws every diagnostic; the exact text is tested by `tests/errors/`.

Keeping the backends in agreement means changing things in pairs:

- `src/text.rs` (the text of numbers and strings) and `src/beneath.rs` (files beneath
  the directory of an `Fs.sub`) are compiled into both the compiler and the runtime
  (`#[path]`), so they use `core` only.
- `runtime/src/universal.rs` (`==`, `<`, hashing, text) mirrors `equal`, `compare`,
  `hash` and `write_text` of `interp.rs`.
- A runtime error needs the same message and position from `interp.rs` and from
  `runtime/src/fail.rs` with its caller in `native/func.rs`.

`runtime/` (`tarn-rt`, `no_std`, outside the workspace) is linked into every native
program. `build.rs` builds it for Linux and with `--features aetheros`, and
`native/mod.rs` embeds both archives. System-specific code lives only in
`runtime/src/os.rs` (Linux, raw system calls, no C library) and `os_aetheros.rs`. The
conventions shared with `native/` (a value is one 64-bit word, or up to four for a small
tuple or enum laid flat, `docs/VALUES.md`; borrowed arguments, owned results, type
descriptors) are stated at the top of `runtime/src/lib.rs` and `src/native/func.rs`. `TARN_LEAKS=1` makes a native program check its reference counting
at exit; every program test runs once that way.

`std/*.tarn` is embedded in `check/mod.rs` and checked with every program. A function
there without a body is an intrinsic: it needs its name in `Intrinsic::by_name`
(`hir.rs`) and an implementation in `interp.rs` and `native/func.rs`. Editing `std/`
moves line numbers that a few error snapshots point at.

Tests are mostly data: `tests/run/**/NAME.tarn` with `.out`, `.err`, `.code`, `.in`,
`.args` (directories named `lib` are modules; `examples/` has its files in
`tests/examples/`), `tests/errors/**/NAME.stderr`, `tests/fmt/NAME.out`, `tests/std/`
(`test` blocks), and the transcripts of `apps/`.

`editors/tree-sitter-tarn/src/parser.c` is generated from `grammar.js` and committed
(`tree-sitter generate`); a change to the parser usually needs one in the grammar too.
