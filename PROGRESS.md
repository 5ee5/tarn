# Progress

| Phase | What | Status |
|---|---|---|
| 1 | DESIGN.md, SPEC.md, 15 example programs | done (e89fbe4) |
| 2 | Lexer, parser, formatter | done (b95ba71) |
| 3 | Type checker, diagnostics, 60+ error snapshots | done (431fdfd) |
| 4 | Interpreter, `run`, `repl`, `test` | done (e402554, 695e2d0) |
| 5 | Native backend (Cranelift) and runtime | done (75094c2) |
| 6 | Standard library | done (088ca56) |
| 7 | grep, JSON formatter, Lox interpreter in Tarn | done (66b59c2) |
| 8 | Language server, tree-sitter grammar | done (f9b8be7) |
| 9 | AetherOS target, boot in QEMU | done (949e343) |
| – | Fuzzing, leak checks, benchmarks | done: parser, formatter, type checker, session and language server fuzzed; backends compared on generated programs; leak and double-free checks in the test suite; six programs timed against C and Python (docs/BENCHMARKS.md) |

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

**Phase 3 (2026-12-22).** The type checker, and with it the first version of the standard
library.

- `src/types.rs`, `src/hir.rs`: types, and the typed tree the backends will run (D27).
- `src/check/`: modules and imports (`mod.rs`), unification (`infer.rs`), constants
  (`consts.rs`), function bodies (`body.rs`, `expr.rs`, `call.rs`), patterns (`pat.rs`)
  and exhaustiveness (`exhaust.rs`, with a missing case shown as a pattern such as
  `(false, Some(_))`).
- `std/prelude.tarn` (1100 lines) and `std/world.tarn` (580 lines): all of SPEC 14.1 to
  14.6 written in Tarn over about 50 built-in functions (D28, D29). `std.json`,
  `std.path` and `std.args` are empty until phase 6. Nothing runs yet, so this code is
  type-checked but untested; phase 4 tests it.
- `tarn check` now reports type errors, and treats a directory as a set of programs (D39).

Tests (`cargo test`, 93 tests, about 25 seconds in a debug build):

- `tests/diagnostics.rs`: 111 type-error cases in `tests/errors/{names,types,assign,
  patterns,structs,control,modules}/`, next to the 62 syntax cases. Every expected output
  was read; about 25 were wrong or poor the first time and led to changes in the checker
  (duplicate reports from parser and checker, a mismatch pointing at the `{` of a block
  instead of at the value, "cannot tell what type" following another error, an arm
  reported unreachable because the arm above it had a misspelt variant).
- `tests/check.rs`: the standard library and all examples check without errors, and 17
  groups of small programs that each rely on one rule (inference of `[]` and `None`,
  generic functions and types, dropped values, `Never`, variant lookup, `?`, patterns,
  assignment, captures, constants).
- `tests/support/mod.rs` has `verify`, which checks what the backends will rely on: in a
  program without errors every type is known and every reference exists. The fuzz tests
  and `tests/check.rs` apply it to every accepted program.
- `tests/fuzz.rs`: four new tests run the checker on random characters, random tokens,
  edited copies of every `.tarn` file (whose imports resolve to other edited files) and
  generated programs. No crash, no hang, every span inside its file.

What the tests found, all fixed:

1. A formatter bug from phase 2: `1 .5` (element 5 of the value 1) was printed as `1.5`,
   a different program. The edited-programs fuzz test found it once `std/` and the new
   error cases joined its corpus.
2. A second formatter bug from phase 2: a comment between the dot and a method name
   (`w. // why` and the name on the next line) moved into the argument list, and the next
   run laid it out differently. Found by a long fuzz run from another seed.
3. `Map` had fields named `keys` and `values` and methods of the same names, which the
   checker (rightly, SPEC 5.2) refused.
4. `examples/stack.tarn` had an unescaped `{c}` in a string (D38).

Longest fuzz run, release build, 90 seconds: `TARN_SEED=500000 TARN_FUZZ=20 cargo test
--release --test fuzz`. That is 60 000 inputs for each of the three parser crash tests,
8 000 generated programs through the formatter, and through the type checker 6 000
random-character inputs, 8 000 random-token inputs, 12 000 edited programs and 1 200
generated programs. No failure after the two fixes above.

Known gaps: `cannot tell what type` is reported per binding, so a function with several
untyped empty lists gets several messages. Unreachable code after `return` is accepted
silently. Both are within SPEC.md.

Changes to SPEC.md in this phase: 3.3 (variant lookup through the expected type), 6.1
(dropped values), 6.4 (`while true`), 6.8 and 12 (`assert` output), 7.4, 9 (no type
arguments at calls), 14 (`check` parameter name, `to_float`, `debug`, `Fs.sub`), 15
(`tarn check PATH...`).

**Phase 4, first part (2026-12-22).** The interpreter, `tarn run` and `tarn test`.

- `src/interp.rs`: a tree-walking interpreter over the checked tree. All intrinsics of
  the standard library (text, lists, files, processes, clock, environment, arguments) are
  implemented on the host. Runtime errors carry `path:line:column`, flush standard output
  first and exit with status 101.
- `src/text.rs`: number formatting and parsing shared with the future native runtime.
- `tarn run FILE [ARGS...]` and `tarn test PATH...`.
- Tests: 90 `test` blocks in Tarn (`tests/std/`: Int, Float, Str, List, Map, Option and
  Result, values and closures, the world through a `Sandbox`); 64 whole programs with
  recorded output (`tests/run/`: 51 runtime-error and exit-status cases, 13 programs that
  use real input, arguments, processes, files and the clock) plus the 15 examples
  (`tests/examples/`); command-line tests for `run` and `test`.

The standard library had never been executed before this phase. All 15 examples ran
correctly at the first attempt and the library passed its tests without a fix: the type
checker and the phase 3 review of the library did their job. What the tests did find:

- Three tests of mine assumed things the spec does not say (a public `hash`, nested
  named functions, a block as a value). The tests were corrected, not the language.
- `Fs.sub`: the spec said "`..` is refused"; the library refuses only a `..` that leaves
  the directory, and treats a leading `/` as the directory itself. The spec was the one
  that was wrong (D47).
- Unoptimised builds overflowed the 1 GiB stack at about 16,000 nested calls (D46).

**Phase 4, second part (2026-12-22).** `tarn repl` (`src/repl.rs`, design in D50, behaviour
in SPEC 15.2): expressions, statements, variables that last, declarations that can be
replaced, `:type`, `:vars`, `:reset`. The session shares standard input with the program
it runs, a line at a time.

Tests: 22 sessions driven through the binary (`tests/repl.rs`) and two fuzz tests that
feed random and edited text to a session with execution switched off (3,000 sessions in a
longer release run, no crash). All of it worked at the first run except two things found
by trying it by hand: a lone `None` produced a message about the session's own `__it`
binding (now the input is checked again as typed, so the message is about the user's
text), and a command typed while an input was unfinished was taken as part of it.

Checks at the end of the phase: `cargo fmt --check`, `cargo clippy --all-targets -- -D
warnings`, `cargo test` (130 Rust tests; through them 90 Tarn tests and 79 programs),
`tarn fmt --check` on all Tarn sources.

Known gaps: the interpreter is not fuzzed with generated programs yet; that comes with
the backend comparison in phase 5, which needs a generator of programs that type-check
and terminate.

**Phase 5 (2026-12-23).** The native backend: `tarn build`, `tarn run --native`,
`tarn test --native`.

- `runtime/` (2,400 lines): the library linked into every program. `no_std`, no C
  library: start code, system calls, a slab allocator, reference counting with a
  work-list free, strings and lists, files, processes, and the universal operations
  driven by type descriptions (D53, D54, D56). Built and embedded by `build.rs`.
- `src/native/mod.rs`: instances of generic functions, type descriptions, constant
  data, linking (D52). `src/native/func.rs`: one function to Cranelift IR, with the
  reference counting rules of D55, overflow and bounds checks, stack checks, closures,
  patterns, and the position protocol for errors inside the library (D57).
- The checker now enforces the limits of SPEC 16 (D60).

Every program in `tests/` and `examples/` (82 programs) now runs three times in
`tests/programs.rs`: interpreter, machine code, and machine code with `TARN_LEAKS=1`.
Output, error output and exit status must be identical, and the third run must end with
no object alive. The 90 Tarn tests of the library run the same three ways.
`tests/backends.rs` generates random type-correct programs and compares the backends on
them (D61): 40 per ordinary test run, and 6,400 in two longer runs for this phase, all
with identical output, status and errors, and none with an object left alive.

What happened, honestly: the first native hello world ran at the first link, and the
first full comparison passed for every recorded program. The mistakes were found by the
checks around it:

- The runtime leaked one empty string per file operation (an eagerly built fallback
  value). Found by the leak count on the three programs that read files.
- The optimiser turned a hand-written string length loop into a call to `strlen`, which
  a program without a C library does not have. The runtime now provides it.
- Cranelift 0.139 differs from the API I knew in a dozen places (memory flags, immediate
  forms, `finalize`); all found by the compiler.
- The generator of random programs needed four rounds before the type checker accepted
  everything it wrote (strings end on their line, an `|` alternative binds nothing, a
  lambda takes all it can, `Ok(1)` alone has no error type). All four were mistakes of
  the generator, and the checker's messages said exactly what was wrong.

Not done in this phase, on purpose: values are not moved out of locals at their last
use, small tuples and `Some(x)` are heap objects, and there is no inlining across
functions beyond what Cranelift does within one. The benchmarks will show what that
costs.

Checks at the end of the phase: `cargo fmt --check` and `cargo clippy -- -D warnings` in
both crates, `cargo test` (133 Rust tests), `tarn fmt --check` on all Tarn sources.

**Phase 6 (2026-12-23).** The standard library. Most of it existed since phases 3 and 4
(the prelude and the world, 1,700 lines of Tarn, with only the 50 operations that need
the machine written in Rust). This phase added what was missing:

- `std.json` (parser with line and column in its errors, compact and indented writers,
  accessors), `std.path`, `std.args`; all in Tarn, specified in SPEC 14.7.
- `Str.strip_prefix`, `strip_suffix`, `split_once` and `List.filled`, which the tools of
  phase 7 would otherwise each write for themselves.
- Tests: 29 new Tarn tests (119 in all), a program that uses the three modules together,
  and `fs_real`, which writes, lists and removes real files and directories in a scratch
  directory the harness provides. Until now only the in-memory `Sandbox` and the error
  paths of the real file system were tested, so the native runtime's writing, appending,
  listing and removing ran for the first time here; all of it agreed with the
  interpreter at once.

The three modules passed their tests at the first run on both backends, except for two
mistakes in the tests themselves (a column I had miscounted, and a list used as a
module constant, which the language does not allow).

**Phase 7 (2026-12-23).** Three programs written in Tarn, in `apps/`:

- `apps/lox/` (1,500 lines): a tree-walking interpreter for the whole Lox language of
  "Crafting Interpreters": scanner, parser with error recovery, resolver, classes,
  inheritance, closures. 44 Lox scripts say in comments what they must print (300 lines
  of expected output and errors); 7 Tarn tests run scripts inside a `Sandbox`.
- `apps/grep/` (760 lines): grep with `-i -v -w -x -F -n -c -l -q -r`, over a regular
  expression engine that compiles a pattern to a small program and follows all its paths
  at once, so no pattern takes more than (pattern size) x (text length). 15 Tarn tests of
  the engine, 87 recorded commands; 78 of them give exactly what GNU grep gives, and the
  other nine differ for reasons listed at the top of the transcript.
- `apps/jsonfmt/` (140 lines): a JSON formatter on top of `std.json`, 28 recorded commands.

`tests/apps.rs` runs all of it three ways (interpreter, machine code, checked machine
code).

What happened: all three type-checked at the first or second attempt and then worked.
The Lox interpreter passed 38 of its first 40 scripts on all three backends at the first
run, and the two failures were mistakes in the expectations (the order in which jlox
reports scanner and parser errors, and a `//` inside a string). The regular expression
engine passed all of its tests at the first run. No bug was found in the compiler, the
interpreter or the runtime in this phase. The world-as-a-value idea paid for itself
here: the Lox interpreter is tested with the clock, output and exit status of a
`Sandbox` without one line written for testing.

What turned out awkward, and what was done:

- Text with many special characters. Usage texts, patterns and JSON were unreadable as
  string literals. Fixed with raw strings (D62); 110 literals in the apps and tests were
  rewritten with them.
- `is_digit` and `is_alpha` written three times. Fixed with `std.char` (D63).
- A list as a module constant (`let flags = [...]`) is refused, because a list can be
  changed and a constant cannot. Left as it is; the message says to use a function, and
  that works.
- A variant may not share the name of a type it is used next to without being written
  qualified (`Json.Bool(true)`). Left as it is; the Lox interpreter chose other names
  (`Truth`, `Text`).
- Rings of references. The Lox interpreter has to empty its environments by hand at the
  end (D65). That is the documented price of reference counting.
- Speed of code that returns `Result` everywhere. The Lox interpreter runs `fib(27)` in
  0.83 s natively (16 s in the Tarn interpreter), but an empty Lox loop costs a
  microsecond per round. The cause is the value layout (D53): every `Ok(x)`, `Some(x)`
  and tuple is a heap object, and one round makes about forty of them. Comparing strings
  was also slow (a `rep cmpsb`); that is fixed (21 ns to 7 ns for a short string, map
  lookups by string 57 ns to 36 ns). The allocations are not fixed in this phase; they
  are the first thing to look at for the benchmarks.

Not done: profiling with a sampling profiler. `perf` is not installed and gdb may not
attach to a process here; three attempts to sample through gdb's Python gave nothing, so
the numbers above come from timing small programs.

**Phase 8 (2026-12-23).** Editor support.

- `tarn lsp` (`src/lsp/`, 1,350 lines with its JSON and unit tests): diagnostics as the text changes,
  hover, go to definition, formatting and document symbols. The checker now records a
  reference for every name (types in annotations, module names and qualified names were
  missing) and a description of every declaration. Programs are found as SPEC 15.4 says:
  a module is checked as part of the open program that imports it, with the editor's
  unsaved text, or of a program found on disk above it.
- `editors/tree-sitter-tarn/`: a tree-sitter grammar with a 100-line scanner for
  significant newlines, queries for highlighting, scopes and indentation, and 21 corpus
  cases.
- `editors/nvim/tarn.lua`: the Neovim setup, and `editors/README.md`.

Tests: `tests/lsp.rs` (13 tests: every kind of name hovered and looked up, modules open
and on disk, UTF-16 positions, malformed requests, and one session with the real binary
over pipes), a fuzz test that drives the server with edited programs and asks about
every line, and `tests/editors.rs`, which runs Neovim without a screen: once to parse
all 123 Tarn files of the repository with the grammar and compare 26 counts per file
with the compiler's syntax tree (4,296 statements, no difference), once to open a file
with the shipped setup and check colours, diagnostics, hover, definition and formatting.

What went wrong on the way: nothing in the server or grammar that the tests found after
the first run; six expectations in my new tests were wrong (miscounted columns and
lines, and a message I had guessed instead of read) and were corrected to what the
program rightly does. One real defect was found by the Neovim test: the braces of a
string interpolation were coloured as ordinary brackets, because a later, more general
pattern won.

Limits: only Neovim was tried. The tree-sitter CLI is not installed here; it was run
from a temporary npm install to generate the parser and run the corpus, so `cargo test`
does not run the corpus cases, only the comparison with the compiler. `tests/editors.rs`
passes without doing anything on a machine without `nvim` and `cc` (it says so).

**Phase 9 (2026-12-23).** The AetherOS target.

What AetherOS gives a program, read from `../aetheros` at 9e3a5cc: a static `ET_EXEC` at
0x400000 of at most 4 MiB, a 16 KiB stack, no `mmap` or `brk` (tinylibc's `malloc` is a
256 KiB arena), 40 system calls, no clock, no environment, at most 16 argument strings,
one pipe to a started program's standard output.

- `tarn build --target aetheros [--aetheros DIR] [--memory MIB] FILE` (SPEC 15.5):
  compiles tinylibc from the AetherOS sources and links the program against it, as
  AetherOS links its own.
- `runtime/src/os_aetheros.rs` (540 lines): everything the runtime asks of the system,
  through tinylibc. The Linux code that was spread over four files moved behind the same
  interface in `os.rs` first. Memory is an arena the compiler puts into the program;
  time is the time-stamp counter; error reasons the system does not give are worked out.
- `tests/aetheros.rs`: builds AetherOS from a copy of its sources, puts 129 Tarn
  programs on its disk and boots it in QEMU twice (11 s). All 129 do what is recorded:
  79 of the 87 cases of the ordinary program tests (the other 8 need standard input, an
  environment, the date or Linux programs, and say so), 6 cases about AetherOS's files,
  programs, clock and memory, and the Lox interpreter running its 44 scripts. The
  programs are run and judged by a runner that is itself a Tarn program and the first
  process of the system.
- `tests/cli.rs`: the new options and their errors, and the layout of the executable.

What the first boots found (D69): the allocator wasted a fixed arena in three ways
that Linux's address space had hidden. All three are fixed, in code that Linux uses too.
And `Str.repeat` was needlessly slow (D73).

`../aetheros` is unchanged: `git status` there is empty, and nothing was built in it.
The copy the test builds from is under `target/tmp/aetheros/` (about 370 MB with the
build).

Limits: standard error of a program started with `Proc.run` cannot be collected on
AetherOS, nor can such a program be given input; there is no way to turn on the
reference-count check there; the clock is right to a few percent. The test passes
without testing anything where QEMU, UEFI firmware or the AetherOS sources are missing,
and says which. Only QEMU with KVM was tried, not real hardware and not QEMU without
KVM.

**Benchmarks (2026-12-23).** `bench/` has five programs in Tarn, C and Python and a
script that builds them, checks that all versions print the same, and times them;
`docs/BENCHMARKS.md` has the numbers and what explains them. In short: compiled Tarn
takes 2.9 to 5.8 times as long as C (`gcc -O2`) on calls, a sieve, floating point and
word counting, and 0.8 times as long on allocation; it is 1.6 to 32 times faster than
Python; the interpreter is 2 to 13 times slower than Python.

Known and not done, in the order I would do them:

- `List.filled` pushes element by element and the list grows by doubling: half the time
  of the sieve and 50 MiB more than needed. It wants an intrinsic that allocates once.
- `Option`, `Result` and tuples are heap objects. The Lox interpreter of phase 7 pays
  for an `Ok` on every evaluated expression (about 1 s per million loop iterations).
- A list of structs is a list of pointers, with a reference count touched on every
  `xs[i]`; borrowing the element for the length of a statement would avoid that.
- A large object gets fresh pages from the system each time and gives them back when
  freed; a small cache of freed pages would avoid the page faults (2 s of system time
  in the memory test of phase 9).
- The interpreter is a plain tree walker with the standard library interpreted too.

Also added: a README.

**State at the end.** All nine phases are done and committed; nothing is pushed. Every
check passes: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` (and
clippy on the runtime for both systems), `cargo test`, `tarn fmt --check` and `tarn
test tests/std` on both backends. Things given up after three attempts: one, the
sampling profiler built on gdb in phase 7 (logged there). `../aetheros` was never
written to.

## After the nine phases

**Endless generic instances (2026-12-23).** `tarn build` no longer runs out of memory on
generic recursion that grows a type; such a program is a compile error everywhere (SPEC
5.7, D76).

- `src/check/instances.rs`: the pass, run at the end of every check. Functions (also
  through lambdas, function values and methods), structs and enums, alone or in a ring.
- Tests: six error snapshots (`tests/errors/types/endless_*`), accepted and refused
  programs in `tests/check.rs`, a program test of recursion that is allowed
  (`tests/run/basic/generic_recursion.tarn`: the same instance, parameters changing
  places, growth off the cycle, through a lambda and a function value), and a
  command-line test that `check`, `run`, `run --native`, `build`, `test` and `test
  --native` all refuse the program from the report with the same message.
- Fuzzing: `generic_recursion_is_refused_exactly_when_it_is_endless` in `tests/fuzz.rs`
  compares the checker with instances made by hand on random families and compiles every
  accepted one; and the generator of programs for the backend comparison now puts such a
  family (a finite one) into half of its programs, so polymorphic recursion runs on the
  interpreter, as machine code and under the leak check.

What the tests found: nothing in the pass; two expectations of mine were wrong (which
function of a ring is named first, and that `tarn test` writes its summary to standard
output even when the file has errors).


**`Fs.sub` and symbolic links (2026-12-23).** A file system made by `Fs.sub` no longer
follows a link out of its directory, in any operation, on either backend (SPEC 14.6,
D77).

- `src/beneath.rs`: `openat2` with `RESOLVE_BENEATH`, shared by the interpreter and the
  runtime. The `fs_*` intrinsics take the directories of the jail and the path; `Fs` in
  `std/world.tarn` carries the list.
- `tests/run/basic/fs_jail.tarn`: read, write, append, exists, is_dir, list, make_dir,
  remove, sub and read_only, each through links that lead out (to a file, to a
  directory, to a missing name, absolute, through `/proc`, in two steps, a loop; as the
  last name and as a directory on the way), and through links that stay inside, which
  work. It ends by listing what is outside: unchanged. Runs on the interpreter, as
  machine code and under the leak check like every program test.
- `tests/cli.rs`, `a_restricted_file_system_cannot_be_raced_out_of_its_directory`: a
  thread swaps files and directories for links to the outside 4,000 rounds long while a
  program uses them, on both backends. Nothing escapes; with the `RESOLVE` flags taken
  out of `beneath.rs` the same test counts 1,991 escapes, so it does catch a hole.
- `tests/std/world.tarn`: the same rules for a sandbox world where they apply (its own
  directory, a part of a part).

Known gaps: on Linux before 5.6 a restricted file system refuses everything instead of
working (D77). The directory of a restricted file system is found by name at each
operation, so someone who can rename it from outside can change what it means. The
AetherOS build was checked by the `aetheros` suite only as far as that suite uses `sub`
(`tests/aetheros/cases/files.tarn`).

**`Fs.sub`, reviewed (2026-12-23).** A second reader tried to break the above and found
no way out through links, and five other faults; all are fixed or decided (D79).

- A restricted file system needs its directory and never acts on its name: the same on
  Linux, in a `Sandbox` and on AetherOS. Before, the last two made, read and replaced
  what had the directory's name. `tests/std/world.tarn` (two new tests),
  `tests/run/basic/fs_real.tarn` and `tests/aetheros/cases/files.tarn` (the same twenty
  lines of output on Linux and on AetherOS).
- Links written with many `..` work while files are renamed: 100,000 tries instead of
  128. `tests/cli.rs`, `links_that_stay_inside_work_while_files_are_renamed`: with the
  old bound nine lookups in ten fail in it.
- The links of `/proc` are refused as links that leave: `fs_jail.tarn` now goes through
  `/proc/self/root` itself with every operation.
- With `openat2` refused, every operation says so. `tests/cli.rs`,
  `without_openat2_a_restricted_file_system_does_nothing`, runs both backends under a
  system call filter, once with `ENOSYS` and once with `EPERM`.
- The in-memory file system says `not a directory` for a path through a file.

Known gaps: a link that stays inside by an absolute target or by leaving and coming
back is refused (D77, D79). The lookup of a link with hundreds of `..` can take
milliseconds while other processes rename files without pause.

**Licence, CI and the oldest Rust (2026-12-23).** D78.

- `LICENSE` (MIT) and `license` in both manifests.
- `rust-version = "1.98.0"` in both manifests. Checked with that version: everything
  builds and all tests pass, the AetherOS and editor suites included. 1.97.0 is refused
  by Cranelift's manifest; forced past that, it builds and passes too, so the bound is
  the dependency's.
- `.github/workflows/ci.yml`: formatting, Clippy with `-D warnings` (compiler and
  runtime, the runtime for both systems), `cargo test`, `tarn fmt --check` and the
  standard library's tests on both backends; on stable Rust and on `rust-version`. It
  installs Neovim 0.12.6 (checksum in the file), QEMU, OVMF and the tools that build
  AetherOS, and checks AetherOS out beside the project at a named commit.
- `tests/support/skip.rs`: a test that cannot run writes a `SKIPPED` line that `cargo
  test` shows, and fails where `TARN_MUST_RUN` says it must run, as in CI. The three
  places that used to skip in silence use it (`editors`, `aetheros`, one test of `cli`).
- Rehearsed: the workflow's steps were run in order in a fresh `ubuntu:24.04` container
  for both toolchains; every step passed and "No test was skipped" was the summary.
  Taking Neovim off the `PATH` gives the two `SKIPPED` lines, and a failure with
  `TARN_MUST_RUN`.

Known gaps: the workflow has not run on GitHub yet (nothing is pushed); what the
rehearsal could not cover are the two checkout steps and the udev rule that opens
`/dev/kvm` (copied from AetherOS's own workflow, where it works). (Since then it has
run there, green on both jobs with no test skipped, for `2ac8953` and `3c4987b`.) Without KVM the
AetherOS suite still runs, more slowly, on QEMU's own processor. `actions/checkout` is
named by its major version, not pinned to a commit.

**The instance rule, reviewed (2026-12-23).** A second reader tried to break the rule
against endless generic instances (D76). No endless program got through; eight other
faults did, and all are mended (D80, SPEC 5.7 and 16).

- `tarn check` no longer runs out of memory writing its message for a ring of functions;
  messages are bounded (`tests/check.rs`, `the_message_about_endless_instances_stays_small`,
  and `tests/errors/types/endless_ring`).
- A type that names itself behind a function type, or in an argument that no field
  holds, is accepted again and runs (`tests/run/basic/generic_behind_fn.tarn`).
- One error for each place where a type grows on a cycle, with every parameter that
  grows there (`tests/errors/types/endless_places`).
- Two declarations of one name are told apart by their modules
  (`tests/errors/modules/endless_same_name`).
- 100,000 instances and 10,000 parts in one instance's type arguments at most, said by
  `check` (`tests/errors/types/too_many_instances`, `too_large_instance`). `tarn build`
  no longer dies on a finite family that is too large to compile.
- `check` is as fast as before the rule on deeply nested types and on thousands of
  generic functions (`deeply_nested_types_are_checked_quickly`).
- The random families of `tests/support/generic.rs` have function types, and fields
  behind a function type or a tag; 12,000 agree with the pass.

Known gaps: a type that is large without generics (thirty bindings that each pair the
one before) still makes the checker itself build 2^30 type nodes; the limit of 10,000
parts is only looked at for the arguments of instances. (Closed since: D96.)

**A time limit for generated programs (2026-12-23).** `tests/backends.rs` gave a run no
limit, and the shrinker keeps the watchdog quiet: when the backends really differed, a
shrunk program that had lost the `k += 1` of its loop ran for ever and the suite with
it. A run now has 10 seconds, after which the whole process group is stopped (the
compiled program is a child of `tarn run --native`) and the run counts as a failure of
another kind, which the shrinker does not follow.
`a_program_that_never_ends_is_stopped` tries it on both backends.

**Small values without the heap (2026-12-23).** D81 to D86, `docs/VALUES.md`. In native
code a tuple, an `Option`, a `Result` and every other enum that does not contain itself
is up to four words wherever it is, not an object. Five commits, each with every test
passing: `same` without identity for values that cannot change (SPEC 10.1); values of
several words in the code generator and the runtime with every type still one; tuples;
`Option` and `Result`; all small enums.

- The Lox interpreter makes 3.4 million objects on its benchmark script where it made
  23.2 million; the timings are in `docs/VALUES.md` 8.1.
- Tests: `tests/run/refs/small_values.tarn`, `flat_enums.tarn`, `flat_stop.tarn`,
  `flat_never.tarn`, `flat_many.tarn`; the program generator of `tests/support/typed.rs`
  has pairs, triples, options and results of them, and a struct that holds them.
- A second reader tried to break it (`docs/VALUES.md` 8.6): three faults of the series
  (a compiler stop on `let x: Str? = todo()`, stack frames that grew with every
  comparison, code as long as an enum has variants at every copy) and two older ones of
  the checker (D86) are mended.

Known gaps: a function with hundreds of locals of several words compiles about three
times slower than before; a `match` with thousands of arms compiles slowly (five
minutes for 4,096), as it did before; an enum with more than 64 variants that has a
number and a reference in the same word is copied about three times slower than as a
box; `match (a, b, c)` on a tuple of more than four words still builds the tuple; the
program generator does not write expressions that never finish at typed places (the
hand-written `flat_never.tarn` does). A frame larger than the 256 KB the stack check
leaves free can still run past the end of the stack: nothing in the code generator
makes one any more, but nothing forbids one either (a function with tens of thousands
of values alive at once). (Closed since: D94.)

**`List.filled` and reads without a count (2026-12-23).** D87 to D89. `List.filled` is
one allocation. In native code `xs[i]`, `p.name` and `let a = xs[i]` take no reference
where the code shows that nothing can take the value away meanwhile
(`src/native/quiet.rs`; the rule is D88).

- Fastest of 7 runs, seconds, before and after both changes: sieve 0.279 to 0.183 (and
  128 MiB to 76), grep 0.999 to 0.720, nbody 0.147 to 0.130, lox 0.971 to 0.904,
  jsonfmt 0.457 to 0.430, words 0.421 to 0.395, fib unchanged, trees 0.438 to 0.459
  (it has no list; see `docs/BENCHMARKS.md`).
- Tests: `tests/run/refs/list_filled.tarn`, `tests/run/refs/borrowed_reads.tarn`; the
  generator of `tests/support/typed.rs` (D89).

A second reader tried to break the reads (78 programs by hand, 32,000 generated, seven
planted faults to see what their checks catch) and found no program that behaves
differently; what they found missing in the leak check and in the generator here is
D89. The comparison of generated programs the task asks for, on the code as it is
after that: `TARN_FUZZ=250 cargo test --test backends generated_programs_run`, 10,000
programs on the interpreter and as native code with `TARN_LEAKS=1`, no difference, 33
minutes. (A first run, on the code before the review, stopped at program 7,410 with a
time-out while the machine was busy with the reviewer's own runs; the 7,409 before it
were the same, and that one is when run alone.)

Known gaps: a `let` borrows only if the whole rest of its block is quiet, so one
call of a function value or one store of a string anywhere after it keeps the count,
and so does a call of a library function that does either inside (`Option.map`,
`List.each`, `Int.to_hex`, `Map.set`: `src/native/quiet.rs` has a test that names
some); a `let` with a pattern (`let (a, b) = xs[i]`) and a `for x in xs` always count;
`a` in `let a = xs[i]` is counted when `xs` is a `var`, even if it is never assigned
after the read. `List.filled` with a count in the billions can run out of memory in
the interpreter and not in native code, whose elements are smaller. Not of this work,
met during it: `tarn run --native` leaves the compiled program running when `tarn`
itself is killed (closed since: D92).

**Benchmarks again, with Lox as the sixth (2026-12-23).** D90, D91,
`docs/BENCHMARKS.md`. `bench/lox.c` and `bench/lox.py` are the Lox interpreter of
`apps/lox` in C and in Python; `bench/run.py` times six programs and takes another
build of the compiler with `--tarn`. Compiled code against the compiler before the
small values: sieve 37% faster, lox 26%, nbody 12%, words 5%, fib the same, trees 3
to 5% slower. The interpreter: fib 12% slower, sieve 8% and nbody 6% faster, the rest
within 1%. Nothing of the compiler, the runtime or the library changed for this, so
the comparison of 10,000 generated programs of the entry above is the one for the
code that was timed.

Known gaps:

- **The interpreter runs `fib` 12% slower** (4.6 s to 5.2 s) since the commit that
  changed `same` (`9147fa8`), a function `fib` never calls. Three attempts: `same`
  kept out of line (5.19 s); `intrinsic`, its caller, kept out of line (5.22 s); the
  whole compiler as one unit of code (6.25 s, and 6.42 s for the old one: slower for
  both, and no difference between them). So it is rustc's division of `interp.rs`
  into units and its inlining across them, not the code that runs. Left as it is.
- **`trees` is 3 to 5% slower** as native code; D91 says what is known and why the one
  thing that helps is not done.
- The two ports of Lox were each checked against the Tarn program on the 44 test
  scripts and the benchmark script, by their writer and again when they were taken
  in. They are not run by `cargo test` or in CI: a change to `apps/lox` that changes
  what a script prints shows only when `bench/run.py` is run.
- `bench/lox.py` needs Python 3.10 or later.

## Loose ends

What the entries above left open and what became of it, one entry per piece.

**A compiled program ends with its `tarn` (2026-12-23).** D92. `tarn run --native` and
`tarn test --native` start the compiled program so that the kernel kills it when `tarn`
goes; killed with `TERM` or `KILL`, `tarn` used to leave it running (an endless loop
went on using a processor). `run --native` also removes the executable as soon as the
program runs, so that a killed `tarn` leaves no `tarn-run-N` in the directory for
temporary files. A test in `tests/cli.rs` kills `tarn` under a program that waits, on
both backends.

Known gaps: `tarn test --native` still leaves its executable behind when it is killed
(it starts it once per test), and that case is checked by hand only: a test block has
no `World` to wait with, and one that loops would be left spinning by the very fault
the test looks for. A `tarn` that is stopped (`STOP`) and not killed leaves its program
running, as a shell does.

**The ports of Lox are tested (2026-12-23).** D93. `tests/ports.rs`: `bench/lox.c` and
`bench/lox.py` are run against the Tarn program (built once as machine code) on the 44
scripts of `apps/lox/tests`, on `bench/lox.lox`, without an argument and on a missing
file; output, errors and exit status must be the same bytes. No difference was found:
neither port changed. 11 s in a debug build. Without a C compiler or `python3` 3.10
the test in question prints its `SKIPPED` line, and fails under `TARN_MUST_RUN`. CI
installs `gcc` and `python3` by name and names `actions/checkout` by the commit of
v5.1.0. This closes the gap of the benchmark entry ("They are not run by `cargo test`
or in CI"). The suite was written with gcc 16.2 and Python 3.14; the compiler and the
Python that CI has (gcc 13.3 and Python 3.12.3 of Ubuntu 24.04) were tried in a
container: no warning, and the three agree on all 45 scripts.

Known gaps: a `cc` that is not gcc (clang) was not tried, and with `-Werror` a warning
of its own fails the test. A port that never ends hangs the test: there is no time
limit, as in `tests/apps.rs`. For `bench/lox.lox` the machine code of the Tarn program
is the reference; the interpreter is not run on it by any test (18 s in a release
build).

**Frames larger than the stack check allows (2026-12-23).** D94. A native function
with a frame of more than 64 KiB is entered through a check of its own, so a program
can no longer write below its stack however large its functions are; it stops with
`stack overflow` at the call, as the interpreter does. Before: a function with one
string of 40,000 pieces (frame 320,040 bytes, 57,896 more than the margin) that calls
itself without end died with signal 11; with 300,000 pieces it wrote into the heap and
then said `stack overflow`. Programs without such a function are the same executables
as before (106 programs compared byte for byte); the largest frame in the tests,
examples, apps and benchmarks is 776 bytes. The programs of the review of the small
values have frames of 168 to 184 bytes now and are not kept as tests; the test
programs are made by `tests/frames.rs` (a function that calls itself, one called by
name, a lambda, a function as a value, a `main`, a test; each on the interpreter, as
machine code and with `TARN_LEAKS=1`). On AetherOS the same programs were run once by
hand in the `aetheros` suite.

Known gaps: a test with a frame that does not fit the stack at all reports `stack
overflow` without a position (a `main` reports it at its own name); a frame of more than 1 GiB is an error of the
native compiler only; what the runtime needs below a frame (9 KiB of the 128 KiB it
has) was measured by hand and nothing checks it again, and there is still no guard
page below the stack; no case in `tests/aetheros` has a large frame; a function that
calls one with a large frame by name is compiled twice; a string of thousands of
pieces that are numbers still compiles slowly (20 s for 9,000).

**The licence and CI commit, read by a second reader (2026-12-23).** D95. Found and
mended: the cases the `aetheros` suite leaves out and its count are now lines in the
output of `cargo test`, not text the harness keeps; a test that may not skip writes
its `SKIPPED` line before it fails, so the summary of CI names it; a wrong name in
`TARN_MUST_RUN` is an error; CI tests with `--locked`, installs the toolchain of
AetherOS without the deprecated detour and does not cancel runs on `main`;
tree-sitter's headers have their notice. Found on the way and mended: `tarn run` took
no argument that is not UTF-8, and an interpreted program ran on after its output
pipe was closed where a compiled one ends (two tests in `tests/cli.rs`). What held:
the licence text, the `rust-version`, every call into `skip.rs`, and no test that
gives up without saying so.

Known gaps: the changes to the workflow have not run on GitHub; the tree-sitter corpus
is not run by CI; with both streams in one file the place of an error line differs
between the backends.

**A type is limited in size wherever it comes from (2026-12-23).** D96. A type of more
than 10,000 parts is a compile error at the expression, pattern or written type that
has it (`src/check/large.rs`, `infer.rs`), and so is a type of an instance
(`instances.rs`). The thirty bindings get one error in 0.07 s and 19 MB; before, 22 of
them took 19 s and 4.3 GB. Ten error snapshots (`tests/errors/types/type_too_large*`),
a program of types just under the limit on both backends and under the leak check
(`tests/run/basic/large_types.tarn`), 52 ways to make a type grow that each get one
short error (`tests/support/large.rs`, `tests/check.rs`), and a random test that knows
the size of every type it makes (`tests/fuzz.rs`). `verify` of `tests/support` fails
on a type of more than 10,000 parts in checked code.

Known gaps: types that grow by one part a line are still copied at every line, so
4,000 lines of `let b = [a]` take 9 s and 2 GB as before, and 10,000 more memory than
there is; the cure is to share types instead of copying them, or a limit on all the
parts of a program. A map of exactly 10,000 parts cannot be written as a literal,
since the list of its entries is one part more. Where a type gets too large late, the
place named is one of those that are too large, not always the first. The text of a
type in the editor's hover is not cut. The checker is 1.5 to 2% slower on
`apps/lox/lox.tarn`.

**The ports of Lox after their review (2026-12-23).** D97. Six findings of a
comparison on 60,000 scripts. An assignment to a local in its own initializer is a
resolver error in all three (`apps/lox/tests/syntax_own_initializer.lox`,
`initializers.lox`; 46 scripts now, where older entries say 44). `bench/lox.c` runs on
a mapped stack of 1 GiB and has `long` counts and lengths; a string of 2 GiB and a
script of 2.2 GiB do what the Tarn program does. The tables of reasons for an
unreadable file are the same. `bench/lox.py` ends as the others do when its output
cannot be written, on a pipe nobody reads and on an interrupt. `bench/run.py --tarn`
looks a name up on PATH and says in one line that a program is missing.
`docs/BENCHMARKS.md` lists what else differs between the three (1,654,730 allocations
in C against 3.4 million objects, three tail calls, memory never freed, the parser)
and says where the agreement ends. `tests/ports.rs` has 59 cases (14 s) and fails on
the old ports. Peak memory of the C version on the benchmark script: 14,532 KiB
before, 14,536 after (medians of 30). Tried with gcc 16.2, gcc 13.3 on glibc 2.39,
clang 23, Python 3.14 and 3.12; 10,000 generated scripts gave no difference.

Known gaps: past 1 GiB of stack the three part: the Tarn program says `stack overflow`
(status 101) with 300 additions around a call 2,999 deep or a million parentheses,
where the ports answer. Started by a program that ignores the signal for a broken
pipe, the Tarn and C programs run on without output and the Python version ends by
the signal. With output and errors in one place, an error after more than 4 KiB of
output stands elsewhere in the C version (its library writes every 4,096 bytes). The C
version needs the GNU C library (`ucontext.h`); built with AddressSanitizer it has the
first stack only, and LeakSanitizer reports the nodes its parser drops at a syntax
error. Scripts over 2 GiB were run in Tarn and C only.

**The frame check, read by a second reader (2026-12-23).** None of its four claims
broke: the entry bytes decoded and tried at their edges in a debugger, 44 functions
with large frames and every number of argument and result words, the lowest byte
written (66,384 below the limit, of 262,144), every way into such a function, 2,000
generated programs, 114 executables identical to those of the compiler before, six
cases on AetherOS. Three small things: the test of D92 looked for the removed
executable a moment too early and failed under load (it waits now); a `main` with a
frame larger than the stack does get a position, its own name, and only a test gets
none (comment and entry above corrected); and "the same bytes" of D94 is true of
executables, not of object files, in which the code now comes after the data. Not
looked at: a function that becomes deep only on its second compiling, frames near
1 GiB, what the runtime's deepest paths write on AetherOS.

**`trees`, half won back (2026-12-23).** D98. The rare loop over descriptors is out of
the loop that frees: `trees` is 2 to 3% slower than before the small values instead
of 4 to 5%, the other five programs are unchanged. One attempt; the other half was
not looked for.

**10,000 generated programs (2026-12-23).** `TARN_FUZZ=250 cargo test --test backends
generated_programs_run` on 37a6908 (the frame check, `operand_vals` in one pass, the
runtime of D98): every program the same on the interpreter, native code and native
code with `TARN_LEAKS=1`, 2,034 s.

**The type-size limit after its review (2026-12-23, on `main` 2026-12-24).** D99.
The type arguments of all instances of a program together have at most 2,000,000
parts (`src/check/instances.rs`, SPEC 16): the program of seven type parameters passed
on in every order is refused in 0.02 s and 12 MB, where it took 11.8 s and 4 GB, and
the one of eight no longer runs out of memory. Unknowns bound to each other cost one
step each (`infer.rs`): 0.15 s and 48 MB for the two hundred lines that took 2 GB. A
call whose result is too large is refused in 0.09 s instead of 70 s. One type that is
too large is one error in the four ways found to get more (`tests/check.rs`,
`type_too_large_once`). Long types in a mismatch are shown where they differ
(`mismatch_long_tuple`, `mismatch_long_types`). A `match` of 48 columns that ends in
`_` is checked in 0.05 s where 36 columns took 25 s, and what the checker says about a
`match` is compared with trying every value (`tests/fuzz.rs`,
`tests/support/matches.rs`). A type nested 9,900 deep takes 193 MB where it took
3.25 GB. The checker is not slower on `apps/lox/lox.tarn` (median 24.8 ms against
26.2 ms, 1,000 runs each; the 1.5 to 2% of the entry before no longer holds). These
figures are the writer's.

Second review (2026-12-24), by a reader who had not written it: no wrong verdict, crash
or difference between the backends in 976,000 generated `match`es against the checker
before, 40,300 programs with size errors and unknown types, and 1.4 million random
unifications against a full recount; the checker 5 to 8% faster than before the
branch. What it did find is fixed: a mismatch 9,900 types deep printed 238 KB and
prints 1 KB; the errors for types that cannot be told inside an expression that had a
size error are back (four errors where the branch gave one), and an unknown is excused
only where it is a part of the refused type or meets it; the error for too many parts
is in the program and not at a line of the library
(`the_type_arguments_of_all_instances_have_a_limit`); long types that differ in length
say so, the place shown is one where they cannot be the same, and the parameters note
is 2.6 KB where it was 39.7 KB (`mismatch_long_deep`). The match comparison fails at
its 600 rounds for four of five seeded faults (seeds 33, 14, 42, 218; run again on the
merged code), and the fifth is no fault. `[]` given to a variable, a parameter or a
field whose type was refused is one error now (`a_type_that_is_too_large_is_one_error`):
the unknowns of a type that meets a type with an error are excused, whatever the error
was, and of 14,080 mutants of the repository's programs 35 lose a "cannot tell what
type" that followed another error, none gets an error or another verdict.

Known gaps: a type is still copied for every use of the local that has it, and so is
the text of its hover, so 100 lines of `[a12, ...]` with fifty elements take 5.6 s and
2.5 GB (55 s before); the cure is to share types. A `Map` of exactly 10,000 parts cannot exist at all,
however it is made: the type needs its `text`, and `Map.text` holds a type of one part
more, so the largest map has 9,999. Exhaustiveness is still exponential where the
constructors of a column leave different arms. A native build just under the limit on
all instances can take 1.94 GB: 199 different flat tuple types of 10,000 parts, 6 MB
of source, 9 to 15 s; it was the same before the limit. A chain of 100,000 unknowns
each bound to the next is checked in 69 s and 183 MB where it ran out of memory: the
end of a chain is found by walking it, so it is still quadratic, and shortening chains
on the way is not certain to be right with the log that undoes a unification. The
tests against the minute-long call and the slow `match` are bounds on time, and the
bounds on memory work on Linux only and read the high-water mark of the whole test
process (`VmHWM`), so they miss a regression behind a higher peak of an earlier test
in the same binary. `brief` in `instances.rs` can still cut a text inside a name, and
two different types of the same name are printed the same, both as before.
