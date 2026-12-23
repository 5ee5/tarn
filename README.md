# Tarn

Tarn is a small, statically typed, compiled language for command-line tools and
systems-style programs. Source files end in `.tarn`; the toolchain is one binary, `tarn`.

```tarn
// Counts the lines of the files named on the command line.
fn main(w: World) -> Int {
  var status = 0
  for path in w.args {
    match w.fs.read(path) {
      Ok(text) => w.out.print("{text.lines().len()} {path}")
      Err(message) => {
        w.err.print("lines: {message}")
        status = 1
      }
    }
  }
  status
}
```

A program can touch the outside world only through the `World` value that `main` is
given: there is no global `print`, no global file system. A function that is not handed
a file system cannot read a file, and a test can hand a program a world that exists only
in memory. That is the language's one idea of its own; [docs/DESIGN.md](docs/DESIGN.md)
says why, and what else was considered.

No null and no exceptions (`Option`, `Result` and `?`), inferred local types, structs,
enums with data, exhaustive `match`, generics, closures, modules. Memory is reference
counted; cycles leak. Integer overflow and indexing out of bounds stop the program with
a message and the line.

## Using it

```
cargo build --release          # needs Rust 1.98 or later; the binary is target/release/tarn

tarn run   examples/hello.tarn  # interpret
tarn build examples/hello.tarn  # compile: a static x86-64 Linux executable, ./hello
tarn check examples             # errors without running
tarn fmt   examples             # standard style
tarn test  examples/wc.tarn     # the `test` blocks of a file
tarn repl                       # interactive session
tarn lsp                        # language server (see editors/)
tarn build --target aetheros examples/hello.tarn   # for AetherOS (SPEC 15.5)
```

`tarn build` needs the system linker `ld`. Building for
[AetherOS](https://github.com/5ee5/aetheros) also needs that system's sources (in
`../aetheros`, or where `--aetheros` or `TARN_AETHEROS` says), `gcc` and `nasm`.

## What is where

| | |
|---|---|
| [docs/SPEC.md](docs/SPEC.md) | the language, its standard library and the toolchain: the truth |
| [docs/DESIGN.md](docs/DESIGN.md) | why it looks the way it does |
| [docs/BENCHMARKS.md](docs/BENCHMARKS.md) | six programs timed against C and Python |
| [DECISIONS.md](DECISIONS.md), [PROGRESS.md](PROGRESS.md) | what was decided on the way, what was done, what is missing |
| `src/` | the compiler: lexer, parser, formatter, checker, interpreter, native backend (Cranelift), language server |
| `runtime/` | what native programs are linked with: allocator, reference counting, strings, the system layer for Linux and for AetherOS |
| `std/` | the standard library, in Tarn |
| `examples/`, `apps/` | 15 small programs; a grep, a JSON formatter and a Lox interpreter |
| `editors/` | a tree-sitter grammar and a Neovim setup |
| `bench/` | the benchmark programs and the script that times them |
| `tests/` | see below |

## Tests

```
cargo test
```

Every program under `tests/run`, every example and every app runs on the interpreter,
as machine code, and as machine code that checks its own reference counting; all three
must print the same and end with the same status. Besides that: snapshots of 181 error
messages, formatter round trips, fuzzing of the parser, checker, formatter and language
server, generated programs compared between the backends, and the standard library's
own tests (`tarn test tests/std`).

Six tests use other programs: two run Neovim, two need the sources of AetherOS, one
of which builds that system from a copy of them and boots 129 Tarn programs on it in
QEMU, and two run the Lox interpreter of `apps/lox` against the same program in C and
in Python (`bench/lox.c`, `bench/lox.py`; a C compiler, and Python 3.10 or later), which
must print the same for every script. Where a program they need is missing they do not
fail, and they do not pass in silence either: `cargo test` shows a line for each,

```
SKIPPED editors::neovim_colours_checks_and_formats_a_file: it needs `nvim` (0.11 or later) and `cc`
```

and with `TARN_MUST_RUN=all` (or a list of suites, `editors,aetheros,cli,ports`) such a
test fails instead. CI ([.github/workflows/ci.yml](.github/workflows/ci.yml)) installs
Neovim, QEMU, the AetherOS sources, `gcc` and Python and sets it, so there every test
really runs: on stable Rust, and on the oldest Rust that works (`rust-version` in
`Cargo.toml`).

## License

MIT: see [LICENSE](LICENSE). The three headers in
`editors/tree-sitter-tarn/src/tree_sitter/` are tree-sitter's own, written there by
`tree-sitter generate`; they are MIT as well, and their notice lies beside them.
