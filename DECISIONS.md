# Decisions

A running log. Newest entries at the bottom of each phase. Each entry says what was
decided and why, so a later change can tell whether the reason still holds.

## Phase 1: design

**D1. Name: Tarn, extension `.tarn`, binary `tarn`.** A tarn is a small mountain lake:
small, clear, self-contained. A web search found no programming language of that name and
no use of the `.tarn` extension (nearest names: Tart, Tern).

**D2. The idea of its own: the world is a value.** No ambient authority; `main` receives a
`World` of separate capabilities, and a `Sandbox` world lets tests run whole programs in
memory. Chosen over error trails and guarded types. Comparison in docs/DESIGN.md.

**D3. Capabilities are enforced by module privacy, not by a type-system feature.** A struct
with a private field cannot be constructed outside its module, and the real I/O intrinsics
are private to `std.world`. This keeps the checker ordinary and lets the sandbox be written
in Tarn, shared by both backends.

**D4. Braces and significant newlines, not indentation.** Easier error recovery, formatter
and tree-sitter grammar (an indentation grammar needs an external scanner written in C).

**D5. Case is enforced by the lexer.** Upper-case names are types and variants, lower-case
names are values. Removes the binding-or-variant ambiguity in patterns.

**D6. No traits in version 1.** Equality, ordering, hashing and text conversion are
structural and universal. Generic functions need no bounds. Cost: types cannot customise
these operations, and ordering maps or functions is a runtime error instead of a compile
error.

**D7. Structs are reference types with `var` fields; closures capture `let` bindings by
value only.** Capturing a `var` is rejected. This keeps reference counting simple (no
hidden boxes) and the rule is easy to explain in an error message.

**D8. Unqualified enum variants are resolved by expected type.** Real programs reuse
variant names (`Number` in a token enum, an AST enum and a value enum), so requiring unique
names per module would be painful in exactly the programs phase 7 asks for.

**D9. Strings are byte strings.** Indexing yields bytes as `Int`; `chars()` decodes when
needed. No separate character type: `'a'` is an `Int` literal.

**D10. Runtime errors raised inside the standard library are reported at the user's call
site.** Otherwise `unwrap` would always point into the library. Implemented by passing the
call position to library functions as a hidden argument.

**D11. Map iteration works on a snapshot; list iteration is by live index.** Both are
simple to implement identically in the two backends, and neither can crash.

**D12. Pipeline: one front end, a typed HIR, two back ends.** The interpreter walks HIR
with tagged values. The native backend monomorphises and emits Cranelift IR with every
value in one 64-bit word; type descriptors emitted as data drive freeing, comparing,
hashing and printing in the runtime.

**D13. The runtime is a `no_std` Rust static library that makes raw system calls.**
Reasons: the output is a static executable that needs only a linker; float printing and
parsing come from `core` and so match the interpreter digit for digit; and the same code
serves AetherOS with a different system-call layer. A C runtime was the alternative; it
would have needed its own float-to-text code on AetherOS, whose libc has none.

**D14. Findings about AetherOS that shape the runtime** (read from `../aetheros`, not
modified): user programs are static `ET_EXEC` at 0x400000 started by tinylibc's `crt0`;
the user stack is 4 pages (16 KiB); tinylibc `malloc` is a 256 KiB arena and there is no
`mmap` or `brk`; there is no clock or environment system call; SSE is enabled and saved
for user threads, so `Float` works. Consequences: the runtime brings its own allocator
over a static arena and switches to its own stack at start-up.

**D15. Tools that are not installed are replaced, not skipped.** `cargo-fuzz`, `cargo-insta`,
`valgrind` and the tree-sitter CLI are missing on this machine. Plan: snapshot tests and
fuzzers are written as ordinary Rust tests with a seeded generator; leak and double-free
checks are built into the runtime's allocator; the tree-sitter CLI is fetched with `npx`.

**D16. Commits.** No Co-Authored-By or session lines. The author identity is shown to the
user and confirmed before each commit, per the user's standing instruction. Nothing is
pushed.

## Phase 2

**D17. The lexer applies the newline rules; the parser never sees a newline it has to
ignore.** The three rules of SPEC 1.6 are applied to the token list in one pass with a
stack of open brackets, so a block inside parentheses (a lambda body) has statements
again. The parser then treats every `Newline` token as a statement end.

**D18. Recovery: report once, then skip to a known point.** After an error the parser is
"recovering": further errors are dropped until it has skipped to the end of the statement,
list element or item. Three additions keep one mistake from producing two messages:
(a) nothing is reported at an invalid token, because the lexer has already explained it;
(b) a missing bracket is not reported when the lexer reported something inside the
brackets (an unclosed string) or when the element before it was already reported as
unfinished; (c) a block that runs into the next top-level item is reported once, at its
`{`. Whether an item keyword inside a block means "missing `}`" or "declaration in the
wrong place" is decided by indentation: at the start of a line with no indentation it is a
new item. This is the only place where indentation is looked at, and only to choose
between two error messages.

**D19. Habits from other languages get their own messages.** `&&`, `||`, `!`, `++`, `;`,
`/* */`, backquotes, `func`/`def`/`class`/`impl`/`import`/`const`, `let mut`, `loop`, `do`,
`|x| ...`, `(x) => ...`, `a ? b : c`, `List<Int>`, `[Int]`, `Point { x: 1 }`, `else` as a
match arm, `->` in a match arm, `:` before a return type, `0...n` and lower-case type
names (`int`, `string`) are recognised and answered with the Tarn spelling. Each has a
snapshot in `tests/errors/syntax/`.

**D20. Nesting is limited to 100 levels, and the compiler runs on its own deep stack.**
Recursive descent needs a depth limit to turn pathological input into an error instead of
a crash. The first fuzz run showed the limit alone is not enough: 100 levels of
parentheses need more than the 2 MiB a Rust thread gets by default in a debug build.
`stack::with_deep_stack` runs the parser and formatter (and later the checker and
interpreter) on a thread with a 64 MiB stack, once per command. The limit is in SPEC 16.

**D21. The formatter is a document printer with one rule for breaking.** The tree becomes
a layout document (text, soft breaks, indentation, groups); a group goes on one line if
its first line fits in 100 columns and is broken at all its breaks otherwise. Inner
groups decide for themselves, so `f(a, fn(x) {` ... `})` keeps the call on one line while
the block inside spans several. There are no options (SPEC 15.1).

**D22. The formatter keeps a list that the author broke, without letting that leak.**
A list or map literal written with a line break after `[` stays one element per line, so a
table of data keeps its shape (`examples/life.tarn`). The first implementation treated
such a list like any forced break, which made the layout around it differ between the
first and second run (a list the formatter broke for width came back as "the author broke
it"). The fuzzer found this. Now the flag breaks only the list itself and is ignored when
anything around it is measured, which makes the two runs agree by construction.

**D23. Comments are not in the tree; they are re-attached by position.** Before a
statement, item, field or arm: on their own lines above it. After code on the same line:
at the end of that line. In the middle of an expression: at the end of the line before
the operand they precede, with a forced line break after. A comment is never moved into or
out of a block, parameter list or bracket; an earlier version moved a comment after the
last parameter into the function body, which the fuzzer also found.

**D24. `tarn fmt` refuses files with syntax errors.** Formatting a tree with error nodes
would guess at the author's intent. The errors are printed and the file is left alone.

**D25. Snapshot and fuzz tests are plain Rust tests.** (Carries out D15.) Error snapshots:
`tests/errors/**/NAME.tarn` with the expected output in `NAME.stderr`; `TARN_BLESS=1`
rewrites them. Fuzzing: a seeded generator (SplitMix64) drives four kinds of input: random
characters, random tokens, edited copies of every `.tarn` file in the repository, and
random programs that are valid by the grammar. `TARN_FUZZ=n` multiplies the rounds and
`TARN_SEED=n` replays a failure. A failing input is shrunk automatically before it is
reported, and an input that takes longer than 20 seconds aborts the run with the seed.

**D26. Parentheses around a type.** `(fn() -> Int)?` needs them, because `fn() -> Int?`
gives the `?` to the return type. The grammar in SPEC 2 now has `"(" type ")"`. The
formatter writes the parentheses only where they are needed.


## Phase 3

**D27. The checker produces a typed tree that both backends run.** `src/hir.rs`: names are
resolved to numbered locals and functions, every expression carries its type, and the
conveniences of the surface language are gone: `?`, `if let`, `while let`, `let ... else`,
compound assignment, map literals, map indexing, `for` over a map, string interpolation
and `assert` are rewritten into calls, `match` and plain assignment. The interpreter and
the native backend then implement one small language, which is the best protection for
the rule that they must agree.

**D28. `Option`, `Result` and `Map` are written in Tarn.** `std/prelude.tarn` declares
them like any other type; the compiler finds them by name. `Map` is an insertion-ordered
open-addressing hash table over two lists. Only the functions without a body in the
standard library are built into the backends (about 50: memory, text, floats, system
calls). Everything else in SPEC 14 is Tarn code that both backends run, so it cannot
behave differently between them. The standard library is compiled into the `tarn` binary
(`include_str!`), so the tool is one file.

**D29. Built-in functions return plain values, not `Result`.** A built-in that can fail
(reading a file, running a process) returns a simple value and leaves a Linux error number
that `sys_errno()` reads; the Tarn code around it builds the `Result` and the message.
This keeps the backends free of any knowledge of generic types.

**D30. Where no value is wanted, the last expression's value is dropped.** SPEC 6.1 now
says so. Without this rule `fn f(xs: List[Int]) { xs.pop() }` and a loop body ending in a
call that returns something were type errors, and half of the phase 1 examples needed a
`let _ =`. The alternative, an "unused value" error, was judged worse for small scripts.

**D31. `while true` without `break` has type `Never`.** So a function whose body is an
endless loop with `return` inside needs no dummy value after the loop.

**D32. A variant is found through the expected type even when its enum is not in scope.**
SPEC 3.3 said "one of those enums [in scope]". With `use shapes` (no braces) a
`match shape { Circle(r) => ... }` would have needed `shapes.Shape.Circle` in every arm.
Patterns never need qualification; the same now holds for `let s: shapes.Shape = Circle(1.0)`.

**D33. The body of a function that contains a syntax error is not type-checked.** The
parser's recovery can leave such a body in a shape the author never wrote, and type errors
about it would be noise. Everything else in the file is checked. Signatures are always
checked.

**D34. One mistake, one message.** Three mechanisms: an expression that failed has the
type "error", which fits everywhere and is never reported again; when two types fail to
match, whatever was still unknown in them is given up, so "cannot tell what type" does not
follow a mismatch; and the reachability and coverage checks of a `match` are skipped when
one of its patterns is itself wrong. The price is that a second, independent mistake in
the same expression can stay hidden until the first is fixed.

**D35. Type arguments are never written at a call.** `first[Int](xs)` parses as indexing
`first`, and the checker answers with "type arguments are not written in a call". The
expected type and the arguments always decide; where they cannot, an annotation on the
binding does (`let xs: List[Int] = []`).

**D36. Runtime errors inside the standard library point at the user's call.** As SPEC 12
requires. Both backends keep one "last call from user code into the standard library"
position and report that, so the two agree without stack walking.

**D37. `assert` is rewritten by the checker.** `assert a == b, msg` becomes: evaluate `a`
and `b` once into temporaries, compare, and on failure call `assert_compare_failed` (in
the prelude) with the source text of the condition, the message and both values. The
message format is in SPEC 12.

**D38. Small corrections to SPEC.md found while implementing it.** `test` is a keyword,
so the parameters of `List.any`, `all` and `find` are named `check`. `Str.to_float`
accepts `"3"`. `Fs.sub` restricts the path as written; it does not resolve symbolic links.
`debug` prints `[path:line:column] text`. `"(a[b]{c})"` in `examples/stack.tarn` was an
interpolation of `c`, which the checker rejected; the braces are now escaped.

**D39. `tarn check DIR` checks programs, not files.** Every file is checked as a program
root, but a file that another given file imports is reported only as part of that
program. A module in a subdirectory names its neighbours from the program's root
(`use util.marks`), so checking it on its own would look for `util/util/marks.tarn`.

**D40. The parser and the checker do not repeat each other.** Missing parameter types and
a misplaced `self` are syntax errors; the checker stays silent where the parser has
already reported at the same position.

**D41. The interpreter walks the typed tree and ignores the types.** Values describe
themselves (a struct value carries its type's id, a list its length), so `==`, `<`, text
and hashing work on any value without type information, and generic functions need no
instantiation. Options, results and maps are ordinary enum and struct values; the three
`Map` hooks in the prelude are called for `==`, text and hashing of a map. The interpreter
is written to be obviously right, not fast: the native backend is tested against it.

**D42. Ordering maps or functions: the message names no type.** SPEC 12 said `values of
type T cannot be ordered`. The check happens at run time on a value, possibly deep inside
a list of tuples, where only "this is a map" or "this is a function" is known. The
messages are now `maps cannot be ordered` and `functions cannot be ordered`; SPEC 12 is
updated.

**D43. Strings and fieldless variants have no identity.** `same` on two strings compares
their bytes, as it compares the values of numbers. Strings cannot change, so identity was
only an accident of the implementation: a literal, a slice and a constant-folded string
would have differed between the two backends. Everything that can be told apart by
mutation, or is built from fields, keeps identity, and SPEC 10.1 now says which
expressions make a new object.

**D44. Runtime error positions are the start of the failing expression.** For `a + b` the
start of `a`, for `xs[i]` the start of `xs`, for a compound assignment the start of the
statement. One rule, easy to reproduce in the native backend, and the message names the
operation anyway. A stack overflow is reported at the call being made.

**D45. One shared implementation of number text and of the math functions.** Float to
text (shortest round-trip), `fixed`, float parsing and string quoting live in
`src/text.rs`, written without the standard library so the native runtime can include the
same file. `sqrt`, `pow`, `exp`, `ln`, `sin`, `cos` and rounding come from the `libm`
crate in both backends. The backends therefore agree to the last bit, on any machine.

**D46. Program stack: 1 GiB reserved, overflow found by address.** The interpreter runs
on a thread whose stack size it knows and compares the address of a local variable with a
floor before every call and every recursive step of `==`, `<`, text and hashing. Freeing
a long chain of objects is done with a work list, not by recursion. Development builds
use `opt-level = 1`: without it the interpreter's frames are about ten times larger
(16,000 nested Tarn calls instead of 250,000) and the tests ten times slower.

**D47. `Fs.sub`: a leading `/` is the directory itself.** `sub("data").read("/x")` reads
`data/x`, as after a change of root. Only a `..` that would climb above the directory is
refused (`a/../b` is fine). SPEC 14.6 said "`..` is refused", which was stricter than the
implementation and than it needs to be.

**D48. Exit statuses of the toolchain.** 0 success; 1 the program has errors, a test
failed, or `fmt --check` found unformatted files; 2 wrong usage or an unreadable file;
101 a runtime error; otherwise the status the program returned. `tarn test` prints `ok` /
`FAIL` lines on standard output in the format now given in SPEC 13.3.

**D49. Tests of the language are written in the language where possible.** `tests/std/`
holds `test` blocks run by `tarn test`; `tests/run/` holds whole programs with their
expected output, error output and exit status; `tests/examples/` holds the same for the
programs in `examples/`. The Rust harness (`tests/programs.rs`) runs all of them through
the binary. `hash` is not part of the public library (SPEC 14.1 lists no such function),
so hashing is tested through map keys.

**D50. The interactive session is the compiler in a loop, not a second language.** Each
input becomes ordinary source: declarations are appended to one module text, statements
become the body of a function whose parameters are the session's variables. The module is
checked from the start at every step (about 15 ms), so the session accepts exactly what a
file would. Values outlive the step that made them, so the session keeps one cumulative
program with numbers that never change and renumbers each freshly checked module into it,
finding functions and types again by their position in the source. For that the source
only grows: a declaration that is replaced is blanked out, not removed. Rejected: an
incremental checker (a large change to phase 3 for one command) and one module per input
(names would have to be imported or qualified).

**D51. Limits of the session that are accepted.** A variable is passed to the next step as
a parameter, so its type must be writable in the session's module; a value of a private
type of an imported module is not kept, with a note saying so. Diagnostics show the
user's lines, but line numbers count the session's module, and a note may show the line
on which the session re-declares a variable (`var n = __b2`). Tests declared in a session
are checked but never run.

**D52. Native code: one instance of a function per list of type arguments.** The checked
tree is generic; `src/native/` compiles a function once for every list of type arguments
it is reached with, starting at `main`. Inside an instance every type is known, so
reference counting, `==`, `<` and text need no run-time type information in the values.
Rejected: one compiled body per function with types passed as hidden arguments (smaller
programs, but every operation on a `T` becomes an indirect call, and Tarn's generics are
used mostly for collections, where that hurts most).

**D53. Every value is one machine word.** An `Int`, a `Float` (its bits), a `Bool`, `()`,
a variant without fields (its number), or the address of an object that starts with a
reference count and a pointer to a description of its type. So every function has the
same shape (n words in, one out), a `List[T]` is the same code for every `T`, and a
closure is called the same way whatever it captured. The cost: `Some(x)` and tuples are
heap objects. Variants without fields are told from addresses by their size: an enum has
at most 4096 variants, and no object lives below address 4096 (SPEC 16).

**D54. Type descriptions are data, and the runtime interprets them.** For each type a
program uses, the compiler writes a small table (kind, field types, names) into the
program. Freeing an object, `==`, `<`, hashing and text are loops in the runtime library
over these tables, the same code paths as in the interpreter, which makes the two
backends easy to keep equal. Simple cases never get there: `Int`, `Float`, `Bool`,
`Str` and enums without fields are compared by inline code. `Map` is written in Tarn; its
description carries the three functions of the library that compare, print and hash it.

**D55. Reference counting rules of the generated code.** A function borrows its arguments
and returns a reference the caller owns. A local owns its value until it is bound again
or the function returns; parameters and the captured values of a lambda are borrowed for
the whole call, which is sound because neither can be assigned (SPEC 5.1, 7.7). Reading
a local gives a borrowed value; it is turned into an owned one only where it is stored,
returned, or kept across code that may assign the local. A value read from a field or a
list is always owned at once, since the object may drop it at any time. The fast path of
counting is inline (load, compare, add, store); freeing and anything unexpected is a call.
Not done: moving a value out of a local at its last use, which would save a pair of
count operations per returned local.

**D56. The runtime library is a second crate, embedded in the compiler.** `runtime/` is
`no_std` Rust without a C library: its own start code, system calls, allocator and string
code, about 60 kB in a program. `build.rs` compiles it and the compiler carries the
archive inside itself, so `tarn build` needs only the system linker `ld` (`TARN_LD` names
another). Programs are static and start in under a millisecond. The text of numbers
(`src/text.rs`) is compiled into both the compiler and the runtime from the same file,
and both use the `libm` crate (D45).

**D57. Where a native program reports errors.** Positions are compiled into the code as
one word (file, line, column) and passed to the runtime function that reports. Library
code passes 0, which means "where the program entered the library": a call from program
code into library code stores its position in a global and restores the old one after
the call; a call through a function value stores its position in a second global that
only library functions read when they are entered that way. The interpreter does the
same with a field of its state, so the two agree by construction.

**D58. The stack of a native program.** The start code maps 1 GiB (not reserved by the
system until touched) and runs the program on it; compiled code compares the stack
pointer with a limit before every call and reports `stack overflow` at that call.
The runtime's own recursive code (`==`, `<`, text, hashing) checks the same limit, and
freeing uses a work list threaded through the dying objects, so a list of a million
links is freed without recursion.

**D59. `TARN_LEAKS=1` also checks.** With it a native program keeps every freed object,
marked, and stops with an internal error if one is counted again; at a normal exit it
prints how many objects are alive. The test suite runs every program a third time this
way. It costs memory, which is why it is not the default.

**D60. Limits are enforced by the checker.** SPEC 16 gave limits (255 parameters, 255
fields) that nothing enforced. They are now errors, together with two the native
representation needs: 4096 variants per enum and 255 fields per variant. Both backends
see the same programs.

**D61. The test suite compares the backends on generated programs.** `tests/support/
typed.rs` writes random programs type first, so that they pass the checker, and keeps
them finite: short loops, calls only to earlier functions, lists that grow only where no
loop over a list can see them, strings clipped wherever they are stored. A program may
end in a runtime error; message, position and exit status are part of the comparison.

**D62. Raw strings, written with backquotes.** Found in phase 7: the usage text of a tool,
a regular expression and a piece of JSON are all painful as ordinary string literals,
because a string ends on its line and `{`, `}`, `\` and `"` each need a backslash
(`"a\{3\}"`, `"\{\"a\": 1\}"`). A raw string is everything between two backquotes,
with no escapes at all, over as many lines as it takes. Rejected: triple quotes with
indentation stripping (the formatter would have to rewrite the inside of a string, and
the rules for it take a page), and a prefix like `r"..."` (still cannot hold a `"`).
The cost: a raw string cannot contain a backquote, and one that spans lines starts at
the left margin whatever the code around it is indented to. The lexer used to answer a
backquote with "backquotes are not used in Tarn"; that message and its test are gone,
and an unclosed raw string is reported at the line it opens on.

**D63. `std.char`.** The Lox scanner, the regular expressions and the JSON reader each
wrote their own `is_digit` and `is_alpha`. Characters are `Int`s, so these are functions
of a module, not methods: `char.is_digit(c)`.

**D64. The programs of phase 7 live in `apps/` and are tests.** Each has its own
directory and its own kind of expectation: Lox scripts say in comments what they print,
grep and jsonfmt have transcripts of commands with their output. `tests/apps.rs` runs
all of them on the interpreter, as machine code and as checked machine code. The grep
transcript was compared with GNU grep when it was recorded; the nine differences are
listed at its top.

**D65. The Lox interpreter empties its environments at the end.** A Lox function refers
to the environment it was declared in, and that environment holds the function: a ring,
which reference counting never frees (SPEC 11). The interpreter keeps a list of the
environments in which a function or class was declared and clears them when the script
is over, so the leak check can still say that nothing else leaked. A Lox program that
builds a ring out of its own objects still leaks them; none of the test scripts does.

**D66. The language server checks whole programs on every change.** `tarn lsp` has no
incremental analysis: after each change it runs the checker of `tarn check` on the
programs the open documents belong to, which takes a few milliseconds for the programs
in this repository (the Lox interpreter, 1,500 lines with the standard library: 28 ms in
a debug build). The checker was already recording, for editors, where each name is
declared; it now also describes every declaration, so that hover needs no second
analysis. What follows from that choice:

- Documents are sent whole (`TextDocumentSyncKind.Full`), and positions are UTF-16.
- JSON-RPC and JSON are written by hand in `src/lsp/` (the JSON part is 250 lines): no
  dependency for it.
- The hard question is not the protocol but "which program is this file part of?",
  because module names are found from the main file's directory. The rule is in SPEC
  15.4. A wrong guess shows as a "cannot find module" error, so the guess is made only
  when that error would otherwise appear.
- The standard library is inside the binary. "Go to definition" into it writes the
  module's source to `tarn-VERSION-std/std/` in the system's temporary directory and
  answers with that file. Diagnostics are never published for files there.
- A panic inside a request is caught and becomes an error response; the fuzzer drives
  the server with edited programs and requires that this never happens.

Beyond what was asked (errors, hover, go to definition): formatting and document
symbols, because both were already there to be called. Not done: completion, rename,
find references.

**D67. The tree-sitter grammar has a scanner for newlines, and is tested against the
compiler.** A grammar cannot say "a newline ends a statement unless the next line starts
with `.`" (SPEC 1.6, rule 3); `src/scanner.c` does, in 100 lines. The other two newline
rules need no code: the parser asks for a newline only where one can end something. The
grammar is otherwise more forgiving than the compiler, since its job is colour, not
judgement. The generated parser (`src/parser.c`, 600 KB) is committed, as is usual, so
that an editor needs only a C compiler.

A second parser written from the same specification can silently disagree with the
first. `tests/editors.rs` loads the grammar into Neovim, parses every Tarn file of the
repository and compares 26 counts per file (statements, calls, operators, match arms
...) with the compiler's own syntax tree. Changing one newline rule in the scanner makes
it fail. The test needs `nvim` and `cc`; without them it reports that it was skipped.
The tree-sitter command-line tool is needed only to change the grammar (`tree-sitter
generate`, `tree-sitter test` for the 21 corpus cases); it is not installed on this
machine and was run from a temporary npm install.

**D68. Programs for AetherOS are linked with its C library, compiled from its sources
at every build.** The task says to build against tinylibc and the system calls, so the
AetherOS build of the runtime (`runtime/src/os_aetheros.rs`, feature `aetheros`, a
second library inside `tarn`) has no `syscall` instruction of its own: it is entered at
`main` from tinylibc's `crt0` and calls `read`, `open`, `spawn_io`, `listdir` and the
rest. tinylibc is not a product one can install; it exists as sources in the AetherOS
tree. `tarn build --target aetheros` therefore compiles those sources (`nasm` once and
`gcc` for each of the seven files, all at the same time, with the flags from AetherOS's
`xtask`, into the build's temporary directory) rather than carrying a copy that would
go stale. That is where the time of such a build goes: 0.22 s for a hello world
against 0.06 s for Linux. The
sources are found by `--aetheros`, `TARN_AETHEROS` or `../aetheros`. The link is the one
AetherOS uses for its own programs plus `--gc-sections`. The runtime's `memcpy` and
friends are weak symbols in this build, since tinylibc has some of them too.

**D69. An AetherOS program brings its memory with it.** The system has no `mmap` or
`brk`, tinylibc's `malloc` has 256 KiB, and the stack a program gets is 16 KiB. The
compiler emits a zeroed arena into the program (`tarn_arena`, in `.bss`, so it costs no
file size); `--memory` sets its size, 64 MiB by default. The runtime puts the stack at
its top (a quarter, at most 8 MiB) and hands out the rest in page runs: a list of free
runs in address order, first fit, neighbours merged on free. The kernel maps and zeroes
the whole arena when the program starts, which for 64 MiB is not noticeable in the tests
(129 programs start in 11 s) but does mean that memory is taken whether used or not.

Three things in the allocator changed because a fixed arena does not forgive what
address space on Linux hides, and all three are now the same code on both systems:

- A large object used to be mapped with 256 KiB to spare, so that it could start at a
  chunk boundary where its header was looked for. It now starts 8 bytes into its own
  pages, after its length, and is recognised by its address (8 more than a multiple of
  16, which no block of a chunk is). It takes the pages it needs and nothing else, and
  on Linux freeing it is one system call instead of two. Blocks are therefore aligned to
  8, not 16; nothing needed 16.
- Chunks (one size of block each) are 64 KiB on AetherOS instead of 256 KiB, and blocks
  above 8 KiB get pages of their own: a program that uses twenty sizes of small object
  should not have 5 MiB of its arena tied up in mostly empty chunks.
- Chunks are never given back, large objects come and go. On AetherOS chunks are taken
  from the top of the arena and large objects from the bottom, so that chunks do not end
  up between large objects and cut the free memory into pieces.

Found by `tests/aetheros/cases/memory.tarn`, which allocates 2 GiB through a 16 MiB
arena; before these changes it ran out of memory, each time for one of these reasons.

**D70. Time on AetherOS is the time-stamp counter.** There is no system call for the
time (the kernel reads the clock chip at boot and keeps it to itself). `Clock.now_ms`
counts from the start of the program with `rdtsc`, which user programs may execute, and
learns the counter's speed from a 32 ms sleep on first use. SPEC already said that the
clock there counts from program start; the alternative, a clock that only advances by
`sleep_ms`, would make timing a computation impossible.

**D71. Error reasons on AetherOS are reconstructed.** `mkdir`, `unlink` and `rmdir`
return -1 for every failure, and a path through a file is "not found". Since Tarn's
errors are strings that programs show to people, the runtime asks afterwards (with
`stat` and `listdir`) what is there and reports the reason Linux would: `already
exists`, `not a directory`, `directory not empty` and so on, `permission denied` when
nothing else explains it. `tests/aetheros/cases/files.tarn` is the Linux test of the
file system with the same expected output, byte for byte. Four reasons that had been
`error N` got words (`argument list too long`, `not a program`, `no space left`, `name
too long`), on Linux too. `Proc.run` can connect only the standard output of the program
it starts, so `Output.err` is empty on AetherOS and the text appears on the console; a
program that needs to tell the two apart cannot, there.

**D72. The AetherOS test runs the test programs inside AetherOS.** "Boot one in QEMU"
would be satisfied by a hello world. `tests/aetheros.rs` instead builds every case of
the ordinary program tests that can run there, six cases about AetherOS itself and the
Lox interpreter with its 44 scripts, 129 programs in all, and boots them in two disk
images. The first program the kernel starts is a runner written in Tarn
(`tests/aetheros/runner.tarn`), which runs each case with `Proc.run`, compares output
and exit status with files on the disk and prints a verdict; the host reads the serial
line for the verdicts and for standard error. Eight cases are left out, each with its
reason printed: they read standard input (which for a started program is the console),
the environment, or the date, or run Linux programs.

The AetherOS repository must not change, and its build writes into its own `target/`.
So the test copies the sources (without `target` and `.git`) to `target/tmp/aetheros/`,
builds there with the system's own `cargo xtask disk`, adds the programs to a copy of
the root file system with `debugfs`, and writes that into the root partition of a copy
of the disk image. QEMU runs as AetherOS's own tests run it. Without the sources, QEMU,
UEFI firmware or one of the tools, the test prints what is missing and passes.

**D73. `Str.repeat` doubles.** It pushed the text `times` times onto a list and joined
the list: 17 ms for a megabyte. It now joins the pieces of length 1, 2, 4 ... that the
bits of the count select: 1.4 ms, most of it the system handing out fresh pages. Found
when the memory test above took 35 s on Linux; it takes 3 s now.

**D74. The benchmarks compare straightforward programs, and nothing was tuned
afterwards.** Each of the five programs is written the way its language makes natural
and does the same work in the same order; outputs must match byte for byte or the script
stops. The C is `gcc -O2`. The numbers reported are the first full run's. Where Tarn is
slow the report says why, with a measurement where one could be taken (the same C file
under `gcc -O1` and `clang`, a C sieve with 8-byte flags, the list fill on its own) and
says so where it is a guess, since no profiler is installed (D15). I did not then go and
make the slow things fast before publishing the numbers: the list of what would help is
in PROGRESS.md.

## After the nine phases

**D75. In this round commits are made without waiting for a go-ahead.** D16 says the
author identity is shown and confirmed before each commit. The instruction for this round
is "don't ask me anything", and the two cannot both be followed. What D16 protects is the
identity, so that is kept: before each commit the name and address git will use are read
and shown, and the commit is made only if they are the ones every earlier commit carries
(`e5 <e5@5ee5.dev>`). D16 applies again when the round is over.

**D76. Generic recursion that grows a type is a compile error, by an exact rule.** `fn
grow[T](n: Int, x: T) -> Int` calling `grow(n - 1, (x, x))` passed `check`, ran in the
interpreter (which has no instances, D41) and made `tarn build` compile `grow[Int]`,
`grow[(Int, Int)]`, ... until the memory was gone; a struct with a field of type
`Nest[(T, T)]?` did the same to the type descriptions. Considered:

- *A limit in the native backend* (so many instances, or types so deep, as Rust does). A
  dozen lines, but `check` would say nothing, the interpreter would go on running what
  cannot be built, the error would come and go with what `main` happens to reach, and the
  specification would have a number in it that means nothing.
- *Passing types at run time* for such functions. That is the design D52 rejected, kept
  alive for a case nobody has asked for.
- *The rule of ECMA-335 (II.9.2) for generic types*, applied to functions as well: an
  arrow between type parameters wherever one declaration uses another, a growing arrow
  where the argument is more than the parameter alone, an error exactly when a growing
  arrow lies on a cycle. Chosen. It is exact (no cycle: finitely many instances; a cycle:
  never finitely many), it needs no number, and it is decided on the checked tree, so
  `check`, `run`, `build`, `test`, the session and the editor all report the same thing.

The rule ignores whether the code is reached: a function that could not be compiled for
any type argument is wrong where it stands, like a type error in a function nobody calls,
and `tarn check` of a module without `main` must be able to say so. A lambda belongs to
its function, since its code is compiled with that function's type arguments. Types that
a function mentions and the three functions a `Map` description names are arrows too:
they cannot close a cycle in a user's program today, but they are what the backend
follows, and the check should not depend on my having thought of every case. The rule is
SPEC 5.7; the pass is `src/check/instances.rs`.

The message names the functions, points at the growing call with "`T` becomes `(T, T)`
here", and spells out the instances that follow from each other. It is tested against a
second opinion that knows nothing of arrows: `tests/support/generic.rs` makes random
families of generic functions or types and decides whether they are endless by making
instances until a type is deeper than a finite family could make it. Checker and
instances agreed on 12,000 families, and replacing "grows" by a wrong test in the
checker fails at the 24th.


**D77. `Fs.sub` is held by the kernel, with `openat2` and `RESOLVE_BENEATH`; no file
descriptor is kept, and nothing weaker is tried.** D38 had settled for restricting the
path as written, and SPEC said so: a symbolic link in the directory that pointed outside
was followed. A capability that anything in the directory can widen is not one. This
replaces that part of D38. Considered:

- *Resolve the path first (`realpath`, or a walk with `lstat`), compare, then open.*
  Works on every system and is wrong: between the look and the open a link can be put in
  place. The request names this race.
- *Walk it myself, one `openat(O_NOFOLLOW)` per part, reading links and restarting.* No
  race, and it runs on old kernels, but it is two hundred lines that reimplement path
  resolution (link counts, `..` against a moving tree) twice over, once per backend, to
  be wrong in ways I would not find.
- *`openat2(RESOLVE_BENEATH | RESOLVE_NO_MAGICLINKS)`.* The kernel refuses the step
  that leaves the directory, whatever it is: a link as the last name, a link on the way,
  a `..` after a rename, a link through `/proc`. Chosen. It needs Linux 5.6 (2020).
  Before that, or where a filter refuses the call, it fails with `ENOSYS`, and every
  operation of a restricted file system then fails with `not supported by this system`:
  failing closed is the only honest fallback for a sandbox. The file system `main` is
  given does not use it and works as before.

What follows from it:

- *One implementation.* `src/beneath.rs` uses `core` and raw system calls only, and is
  compiled into the interpreter and into the runtime (`#[path]`, like `src/text.rs`), so
  the two backends cannot differ in what they refuse.
- *The intrinsics take the jail.* Every `fs_*` gets the list of directories given to
  `sub`, outermost first, and the path. The first is opened as it is written (it was
  named by a file system that may go anywhere), each further one beneath the one before,
  the path beneath the last. So `fs.sub(a).sub(b)` cannot be turned into `a` by a link
  in `b`, which joining the two to one path would allow.
- *Nothing is kept open.* An `Fs` could hold the descriptor of its directory, which
  would also pin the directory against being renamed. Tarn has no finalisers, so the
  descriptor would never be closed, and a value that is copied freely would own a
  resource. The directories are opened at each operation instead (two more system calls)
  and closed after it. The cost: the directory is found by name each time, so replacing
  the directory itself, from outside, changes what the file system means. That needs
  write access to the directory above, which is outside the sandbox; what is inside
  cannot do it.
- *Absolute links are refused even when they point inside.* That is what
  `RESOLVE_BENEATH` does (`RESOLVE_IN_ROOT` would read them as relative to the
  directory, which changes what an existing link means). Said in SPEC 14.6.
- *`..` is still taken out of the path as written*, before anything is looked up, as in
  a sandbox world: `a/../b` is `b` even if `a` is a link. One rule for both kinds of file
  system, and "path leaves the sandbox" stays an error of the path alone.
- *Making and removing* open the directory that holds the name beneath the jail and
  then use `mkdirat` and `unlinkat` on the name, which follow no link: `remove` takes
  away a link and never its target.
- *Its own directory.* `remove("")` on a restricted file system is `permission denied`
  everywhere, also in a sandbox world (where it used to say `no such file or directory`
  at the top and removed the directory below it): the name is not in the directory.
- *AetherOS* has no symbolic links (its file system has none, and the system calls take
  whole paths), so there the directories and the path are joined to one path.

**D78. MIT licence; CI that cannot skip; `rust-version` 1.98.0.** Three things asked
for together.

*Licence.* MIT, in `LICENSE`, with the holder named as on the sibling project AetherOS
("5ee5"), and `license = "MIT"` in both manifests.

*A skipped test must be seen.* Four tests need programs that do not come with Rust
(Neovim; QEMU and the AetherOS sources). Without them they used to print "skipped" and
pass, and `cargo test` hides what a passing test prints: a machine without Neovim
looked exactly like one where the editor tests had passed. Considered:

- *Fail when a tool is missing.* Then `cargo test` fails on most machines for a reason
  that is not a bug.
- *`#[ignore]`.* Decided when the test is compiled, not when it runs, and an ignored
  test is one that nobody runs anywhere.
- *Say it where it is seen, and let a machine promise that it has the tools.* Chosen:
  `tests/support/skip.rs`. A test that gives up writes `SKIPPED suite::test: it needs
  ...` straight to standard error, which the harness does not capture, so the line is
  in the ordinary output. `TARN_SKIPPED` names a file that collects these lines.
  `TARN_MUST_RUN` (suites, or `all`) turns a skip into a failure. CI installs
  everything and sets `TARN_MUST_RUN=all`: there a test either ran or the job is red,
  and a last step prints the list of skipped tests, which is therefore empty.

The cases that the AetherOS suite leaves out by design (`SKIPPED` in
`tests/aetheros.rs`: programs about Linux, each with the reason and the case that
stands in for it) are not skips in this sense and are listed as before.

*CI* (`.github/workflows/ci.yml`): one job, twice: on stable Rust and on the
`rust-version` of `Cargo.toml`. Formatting and Clippy run on stable only, since lints
change between versions; everything else runs on both: `cargo test`, `tarn fmt
--check`, and the standard library's tests on both backends. Neovim is the release
archive of a named version with its checksum in the workflow, because the Neovim of
Ubuntu 24.04 (0.9) is older than the 0.11 the tests need. The AetherOS sources are a
second checkout beside the first, at a commit named in the workflow, so that a change
over there cannot turn this project red; the commit is moved by hand. KVM is switched
on as AetherOS's own CI does it. The steps were rehearsed before the first push by
running the `run:` blocks of the workflow, in order, in a fresh `ubuntu:24.04`
container (what is not rehearsed: the two checkout actions and the udev rule).

*`rust-version`.* The edition needs 1.85 and the code uses nothing newer than what
Cranelift 0.139 already requires, which is 1.98.0. Measured, not read off: with 1.98.0
everything builds and every test passes, AetherOS and editors included. With 1.97.0
`cargo build` stops, because Cranelift's manifest says 1.98.0; told to ignore that
(`--ignore-rust-version`, with the two `rust-version` lines of this project taken out)
1.97.0 builds it and passes the tests too. So the bound is Cranelift's promise and not
anything in this code, and 1.98.0 is the oldest version with which the ordinary
commands work. The runtime's manifest says the same, since the build script builds it
with the same Rust. Older would need an older Cranelift.

**D79. What the review of `Fs.sub` found, and what was done about each.** A reviewer
who had not written D77's code tried to get out of a restricted file system. Through
links it could not: 25,875 cases of operation, link and path, and races and exhausted
descriptors, all held. It found five other things.

- *A restricted file system acted on the name of its own directory*, in a `Sandbox` and
  on AetherOS: with no directory `part`, `fs.sub("part").write("", ..)` made a file
  `part` beside the sandbox, and with a file there, `read("")` read it and `write("")`
  replaced it. On Linux the directory is opened first, so none of this could happen
  there, and the three disagreed. Now the rule is in SPEC 14.6 and holds everywhere: the
  directory must be a directory at each operation (`no such file or directory`, `not a
  directory`), and the empty path is the directory itself, which no operation makes,
  reads, replaces or removes. The in-memory file system checks this at the start of
  every operation (`Fs.no_directory`); the AetherOS side of the runtime asks for the
  kind of the directory before it joins the path. Along the way the in-memory file
  system learnt to say `not a directory` for a path through a file, as both systems do.
- *`error 11` under renames.* The kernel gives up a walk through `..` beneath a
  directory when any file on the machine is renamed meanwhile, and asks to be called
  again. 128 tries were not enough: with four processes that only rename, a link with
  20 `..` failed 3% of the time and one with 500 `..` nine times in ten. Considered:
  trying without end (a program that cannot be stopped by a kernel that keeps saying
  no), a time limit (a clock in code that has none), a larger bound. Chosen: 100,000
  tries. One walk through 500 `..` succeeds about once in 770 tries under that load, so
  the bound is not reached, and the loop still ends. Should it ever be reached, the
  text is `try again` and no longer a number.
- *The links of `/proc` were refused with the wrong reason*, `too many symbolic links`:
  `RESOLVE_NO_MAGICLINKS` answers `ELOOP`. The flag stays, since it is what keeps a
  descriptor-like link from being followed at all. When a walk ends in `ELOOP` it is
  asked once more with `RESOLVE_BENEATH` alone and `O_PATH`, which opens nothing that
  can be read or written and makes nothing: if that says the link leaves, that is the
  reason given. A real loop still says `too many symbolic links`.
- *Links that stay inside by an absolute target, or by going out and coming back*, are
  refused. That is D77's choice and stays: the kernel judges each step, and a rule that
  judged the end of the way instead would have to be built on something else. SPEC 14.6
  now names the second kind too.
- *Without `openat2`*, `remove("")` said `permission denied` and `make_dir("")`
  `already exists`, the two answers given without a lookup. Both now ask the system
  first, so every operation says `not supported by this system`. A filter that answers
  `EPERM` instead of `ENOSYS` (older container runtimes) gave `error 1`; it is now
  `operation not permitted`.

**D80. The instance rule after its review: exact for types, one error per place, and two
limits.** A reviewer who had not written D76's pass found no endless program that was
accepted. It found eight other things, and each needed a decision or a repair.

- *What a type needs is what its description needs.* D76 let a type use every type that
  appears in its fields, "also inside another type", as ECMA-335 does. That refused
  `struct Stream[T] { head: T, tail: Thunk[Stream[(T, T)]] }` with `Thunk[T] { run:
  fn() -> T }`, and a type that names itself inside the argument of a type whose fields
  never hold that argument. Both ran on every backend before D76, and D76 called its
  rule exact. Now the rule follows what the backend follows: a function type needs
  nothing, and an argument is gone into only where the fields of the type it is given to
  hold their parameter (worked out once for all types, to a fixed point). The argument
  still tells one instance from another, so the arrow into the parameter stays, and
  `E[T] { More(List[F[T]]) }` with `F[T] { e: E[(T, Int)] }` is still refused though no
  field holds a `T`. Considered and rejected: keeping ECMA's rule and correcting the
  two sentences that claimed exactness. It refuses working programs for no reason a
  user could be given.
- *One error per place where a type grows on a cycle.* D76 reported one per group of
  functions. Then of two growing calls only one was shown, and after mending it the
  next run showed the other; and one call that grew two parameters was reported twice.
  A place is a call, a use as a value, or a field; all parameters that grow there are in
  its one label. A ring of 300 functions that all grow gives 300 errors. That is what
  is wrong with it.
- *Messages of a size that can be read.* The note that spells out the instances went
  once round the cycle before it looked at its own length, and a ring of eight functions
  passing tuples of twelve needed 12^8 type nodes: `tarn check` ran out of memory,
  which is the fault the rule exists to remove. The note now stops at the first
  instance that is long, the headline names three functions and counts the rest, and
  the places on the way round are shown up to four.
- *Names with their modules* where two declarations on a cycle have the same name:
  `lib.left.step` and `lib.right.step` call each other, and neither calls itself.
- *Speed.* The pass hashed every nested type of every expression again at each level
  (cubic in the nesting: 150 s for 1,200 nested bindings) and searched the graph once
  per growing arrow (18 s for 8,000 functions). Types already gone through are
  remembered whole, and cycles are found with one pass of Tarjan's algorithm. Both
  cases take a second or less, as before D76.
- *Limits: 100,000 instances, 10,000 parts.* D76 rejected a limit as "a number that
  means nothing", and for endless recursion that stays right. But finite is not
  feasible: 26 functions that each double a tuple make one type of 2^26 parts, a
  function of 24 type parameters that shifts `Int` or `Str` in makes 2^24 instances,
  both passed `check`, ran in the interpreter and took `tarn build` down with an
  allocation failure. Considered: leaving it (the backends then differ, which the
  project forbids); a limit in the native backend alone (the same difference with a
  better message). Chosen: the checker counts what the declarations without type
  parameters use, transitively, and refuses the program at the first instance too many
  or too large, for every backend. The count uses the same uses as the rule, so it
  needs no second notion of instance; it runs only when the rule found no cycle, since
  only then does it end by itself. The numbers are far above what programs need (the
  Lox interpreter needs 173 instances, each with type arguments of at most 3 parts;
  the largest in the tests has 32) and far below what the backend can take.
- *SPEC 5.7* now says what holding a type means, that a method has its type's
  parameters first, and that arguments are written or inferred.

The second opinion of D76 (`tests/support/generic.rs`) learnt function types and fields
behind a function type or a tag. It agrees with the pass on 12,000 families, and
either way of getting the new rule wrong (arguments always gone into, or never) fails
within 16.

**D81. Small values are several words, wherever they are; tuples and enum values have
no identity.** `docs/VALUES.md` compares four ways to stop allocating for `Option`,
`Result` and small tuples, with three prototypes and a census of eight programs, and
chooses the fourth: a value of such a type is its words (the variant's index and the
payload, or the parts of the tuple) in registers, in fields, in closures and in the
elements of a list, up to four words; larger ones stay objects. This replaces "every
value is one word" (D53) for native code. Considered and rejected, with numbers there:
cheaper boxes (the objects are still made, and most of the gain is not the allocator's
time); tagging the word (leaves `Int?`, `Result[Int, Str]` and all tuples boxed);
several words in registers and a box at every store (can allocate more than today: 27
times the tuples in `bench/words`, and two representations of every type).

It costs the language one thing, whichever of the three unboxed designs is taken:
`same` on two tuples or two enum values with fields can no longer ask whether they are
one object. SPEC 10.1 now says that values that cannot change have no identity, and
`same` compares them part by part, as it always did for strings. Before, `same((1, 2),
(1, 2))` was false and `same(p, p)` true; now both are true. Considered: keeping
identity for the types that stay boxed (then `same` would depend on a size limit of
the compiler); making `same` on these types a compile error (`same[T]` is generic, so
a generic function that calls it would become an error for some of its instances
only). Three assertions of `tests/std/values.tarn` stated the old rule (`not
same(Some(1), Some(1))`, `not same((1, 2), (1, 2))`, `same(pair, pair)`); the first two
now say the opposite, the third stays, and a test of twenty-one assertions on the new rule
is added. That is a change of the specification, not a test weakened to pass.


**D82. Every small enum that does not contain itself is laid flat, not only `Option`
and `Result`.** The task names `Option`, `Result` and small tuples; `docs/VALUES.md`
kept the enums of a program's own as a last step to be measured by itself. Measured
(section 8): the Lox interpreter makes 3.4 million objects where `Option`, `Result`
and tuples alone leave 7.6 million (of 23.2), jsonfmt 4.4 where they leave 4.7, and no
program is slower. So it stays. The rule is one of the declaration (a variant with
fields; does not contain itself through tuples and type arguments of enums), so
`Option` and `Result` need no rule of their own, and the limit of four words decides
for each instance. Considered: stopping at the two library types (a `Value` or a
`Json` is made and taken apart as often as an `Option`, and a rule by name would make
a program's own `Maybe[T]` slower than the library's for no reason a reader could
see).

**D83. Type descriptions say which words are references with a bit mask; a flat enum
is counted with one bit test per word.** Two things were slower than the one-word
representation until they were done, both measured in `docs/VALUES.md` 8.2 and 8.3.
Freeing an object by reading a description per field cost `trees` 10%; a mask of the
words that are references (per object, and per variant of an enum) brings it back,
and the slow walk remains for what a mask cannot say. Counting a flat enum by a chain
of tests of its index made the Lox interpreter slower with flat enums than without;
testing one bit of a constant, shifted by the index, for each word that is a number
under one index and a reference under another, makes it faster. Considered: calling
the runtime to count a flat value (a call where there was an increment); sorting the
variants' fields so that references share words (changes nothing for `Result[Int,
Str]`, where there is one word and it is both).

**D84. Three and four result words go through the caller's stack, by Cranelift's own
rule.** The System V convention returns two words in registers. For more, Cranelift's
setting `enable_multi_ret_implicit_sret` passes a hidden address; the alternative was
a convention of Tarn's own (results in an area the caller passes explicitly, or
Cranelift's `tail` convention, which has more result registers). The setting is one
setting and keeps one convention for every function, including the ones the runtime
calls; the `tail` convention is noted in `docs/VALUES.md` 8.5 as not tried.

**D85. A flat enum that would take more than eight tests and count operations to copy
is counted by the runtime.** Found by the review of small values (`docs/VALUES.md`
8.6): the chain of tests of D83's last case is written at every copy and every drop,
and its length is the number of variants, so an enum of 200 variants made a program
of 12 MB that took a minute to compile. Beyond the limit, generated code puts the
value on the stack and calls `tarn_incref_at` or `tarn_decref_at`, which read the
variant's mask from the type's description. Eight, because the types of the programs
at hand need at most five (`Result[Flow, Failure]`) and would lose their speed to a
call. Considered: a function of its own per type, compiled once (as fast as the code
in line, but a second kind of function in the code generator, for enums nobody has
shown to matter); a table of masks indexed by the variant (no call, but only for the
enums without another flat enum inside).

**D86. Two faults of the checker that the same review met.** (1) The arms of a `match`
that is used as a statement keep no value: the body of `fn m(n: Int) => match n { 1 =>
n + 10, _ => n + 20 }` was a `match` of type `()` whose arms were numbers, and both
backends handed the number on (the interpreter then stopped with an internal error at
`m(1) == ()`). An arm with a value is now wrapped so that the value is dropped there,
as `if` already did. (2) An enum without variants: `Err(_)` of a `Result[Int, Void]`
was "an arm that can never be reached" and, when left out, "not matched". The second
is the rule of SPEC 8 (coverage is decided on the types alone), so the first gives
way: a pattern for a type without values counts as reachable. Considered: treating
such types as having no values in both checks, so that the arm may be left out (a
rule about which types are empty, through tuples, generics and recursion, for a
feature nobody asked for).

**D87. `List.filled` is one allocation, through an intrinsic of the prelude.**
`List.filled(n, x)` was a loop of `push`: for a million elements, twenty allocations
and as many copies while the list grew, and a million count operations. It now checks
its count in Tarn, as before and with the same message, and calls `List.copies`, an
intrinsic that is not public: the interpreter makes the vector in one piece, the
runtime allocates the elements once, writes the value `n` times and adds `n` to the
count of each object in it once. A count for which there is no memory (`1 << 61`) is
`runtime error: out of memory` on both backends, with the position of the call in the
interpreter and without one in native code, as SPEC 15.3 has it for memory (the commit
that made the change says "with the position on both backends", which is wrong); the
interpreter asks for the memory with `try_reserve_exact` so that it can say so instead
of stopping inside Rust. Which counts are too large differs between the backends: an
element is 8 bytes in native code and more in the interpreter. Considered: `filled` itself as the intrinsic (the check of
the count and its message would be written twice, in Rust, for two backends); a
`List.with_capacity` and the loop of `push` kept (one allocation, but still a call
and a count for every element).

**D88. A value read out of an object is borrowed where nothing can take it away.**
`xs[i]` and `p.name` took a reference and gave it back, two count operations for
every read, because the list may let go of the element while the value is in use
(`xs[i] = other`, `xs.pop()`). Native code now leaves both out in two places, and
only when the code itself shows that no object lets go of anything meanwhile:

- an *operand that is used at once*: the object of `p.name` and of `xs[i]`, the
  operands of an operator and of an interpolation, the arguments of a call to a quiet
  function, the object and the value of a store, the subject of a `match` without
  guards, if every operand evaluated after it is quiet;
- a *local that borrows*: `let a = xs[i]`, where `a` and the local the read starts
  from are never bound again (`let`, not `var`), and no statement in the rest of the
  block disturbs.

"Disturbs" (`src/native/quiet.rs`): an assignment to a field or an element whose type
can hold a counted reference; the two intrinsics that shorten a list; a call of a
function value; a call of a function that does one of these, found once for the whole
program over the call graph. Everything else is quiet, also growing a list and giving
a local a new value. A map compares, prints and hashes through functions of the
library; if one of them were not quiet nothing would be. Every intrinsic is named in
the analysis, so that a new one has to be put on one side.
The rule is about what the code says, never about what it does: `if false { xs.pop() }`
disturbs. Considered: (1) only the benchmark's shape, `let a = xs[i]` followed by
reads of fields (it would miss `a.x += b.y` through a quiet function, and the operands,
which are most reads); (2) following what each store can reach (an alias analysis:
`ys[0] = v` disturbs `xs` only if `ys` may be `xs`), which finds more and is the kind
of reasoning the interpreter cannot check; (3) counting lazily at run time (a bit in
the object that says "borrowed"), which costs every read something. The interpreter is
unchanged: it has no counts.

**D89. The leak check shows a read of a freed object, and the generator aims at one.**
`TARN_LEAKS=1` caught a freed object only when it was counted again; code that takes
no reference where it should then only *reads* the object, which was kept as it was,
and the program printed the right text. A freed string is now filled with `~`, a
freed list is empty, and the fields of any other freed object are overwritten with
`~~~~~~~~` (SPEC 11); this is done out of line, because code added to the function
that frees made `trees` 5% slower. The program generator had the same blind spot from the
other side: its strings were literals, which are never freed. `clip` now always makes
a new string, every generated `main` begins with three reads of values that only a
list or a struct holds, each followed by code that may take the value away, and the
same shapes come up at random elsewhere. Measured by breaking the analysis in four
ways and counting how many of 400 generated programs then differ between the
backends: every function quiet, 211; no store disturbs, 199; operands borrowed
whatever follows, 108; borrowing from a `var`, 16 (the first three counted before the
generator learnt to start from a `var`, the fourth after). Before these changes: 0 of
300 for the first, the only one tried. The four switches were temporary and are not
in the code.

The second reader (D88 had one: 78 programs written by hand and 32,000 from a
generator of their own, no difference found) planted seven faults of their own and
showed what the generator here could not write: a read through several objects with
one link in the middle taken away, a value that is itself an object, another name for
the same object, a disturbance inside a later statement or in the value of the block,
a callee that takes its own argument away. Every `main` now also builds a struct of
lists of structs and of lists and does one such read (`deep` in `typed.rs`). Of 400
programs, with the reviewer's switches: operands borrowed whatever follows, 138; a
field store does not disturb, 117; `truncate` does not let go, 78; the value of a
block not looked at, 77; a call of a function value is quiet, 50; borrowing from a
`var`, 16; every callee quiet for its arguments, 11; no fault, 0.

**D90. The sixth benchmark is the Lox interpreter, written three times.** `bench/`
holds programs of 20 to 60 lines; `apps/lox` is 1,500 lines of the kind the small
values of D81 were for (an `Option` or `Result` at every step, enums with payloads,
maps, closures). Its script, `bench/lox.lox`, calls, loops, makes closures, objects
and a linked list. To stand in the same tables it needs what the other five have, the
same program in C and in Python: `bench/lox.c` and `bench/lox.py` are the Tarn
program part for part (scanner, parser, resolver, an evaluator that walks the tree;
environments as arrays, globals, fields and methods in tables by name; the C version
counts references as Tarn does), and each prints what the Tarn program prints, with
the same errors and exit status, for all 44 scripts of `apps/lox/tests` and the
benchmark script. Two differences in how they work are kept because each is what the
language makes natural: the Python evaluator finds its method in a table by the class
of the node (a `match` over the classes tries them one after another and took 10 s
instead of 4), and the C version leaves at a runtime error with `exit` instead of
handing a result up through every call. Considered: the Tarn program alone in a table
of its own (no measure of what the numbers mean); an existing Lox in C (`clox` is a
bytecode machine, another algorithm).

**D91. The runtime's functions are not aligned, and `trees` stays 3 to 5% slower.**
After the small values the function that frees an object is twice as long, and
`trees`, which does little else, went from 0.40 s to 0.41-0.42 s. A runtime built with
`-C llvm-args=-align-all-functions=6` brings it back to 0.40-0.41 s and moves no other
benchmark by more than 2% (`docs/BENCHMARKS.md`). It is not switched on: the option
belongs to LLVM and is handed through rustc, neither of which promises to keep it, and
the build script would have to set `RUSTFLAGS` for the runtime; that is a way for the
build to break on another toolchain, bought for one program of 39 lines whose time
moves by more than that with the address of its code. Considered also: aligning the
functions the code generator emits (tried for the small values, no effect on `trees`,
kept out); shortening the path through the freeing function for objects of one-word
fields (not tried: without a profiler on this machine it would be guessing).

**D92. A compiled program is tied to the `tarn` that runs it, by the kernel.** `tarn
run --native prog.tarn` is two processes, and killing the first left the second: the
interpreter is the reference, and there the program is gone with `tarn`. Considered:

- *Replace `tarn` by the program (`exec`).* One process, the exact exit status, nothing
  to tie. But the executable is a temporary file that `tarn` removes afterwards, and
  `tarn test --native` runs it once per test and reads what it printed, so it needs a
  second way in any case.
- *Catch the signals in `tarn` and pass them on.* Does nothing for `KILL`, which is how
  a test harness with a time limit ends a `tarn`, and needs signal handlers in a
  program that has none.
- *`PR_SET_PDEATHSIG`.* Between `fork` and `exec` the child asks the kernel to send it
  `KILL` when its parent goes, and then looks whether its parent is still the `tarn`
  that started it (it may have gone in between; then the child does not start). Chosen:
  two system calls, and it holds for every way `tarn` can end. It is Linux only, as the
  compiler's native side is.

The signal is `KILL` and not `TERM`: Tarn programs have no handlers, an interpreted
program killed with its `tarn` does not flush what it had not written yet either, and
a program that ignored the signal would bring the fault back. `run --native` removes
the executable right after starting it, which Linux allows for a running program.

**D93. The ports of Lox are run by `cargo test`; the action of CI is named by its
commit.** D90 says that `bench/lox.c` and `bench/lox.py` print what `apps/lox` prints,
and only `bench/run.py` checked it, by hand. Now the suite `ports` (`tests/ports.rs`)
builds the C version (`gcc`, else `cc`, with `-O2 -Wall -Wextra -Werror`) and runs each
port on the 44 scripts of `apps/lox/tests`, on `bench/lox.lox`, without an argument and
on a file that is not there: standard output, standard error and exit status must be
those of the Tarn program, byte for byte. The Tarn program is built once as machine
code and run that way. Considered for the Tarn side: the interpreter (the reference,
but 18 s for the benchmark script in a release build and minutes in a debug build); the
expectations in the comments of the scripts (nothing for `bench/lox.lox`, and a second
reader of those comments); that the machine code does what the interpreter and the
comments say is already the work of `tests/apps.rs`. One test for each port, so that a
machine with a C compiler and no Python 3.10 still tests the C version; each skips by
the convention of D78 under the suite name `ports`. The whole suite takes 11 s.
Warnings are errors because the file has none today; a compiler that finds one fails
the test, which is meant. In `.github/workflows/ci.yml` `actions/checkout` is named by
the commit of v5.1.0 (`fbc6f3992d24b796d5a048ff273f7fcc4a7b6c09`, where the tags `v5`
and `v5.1.0` both pointed on 2026-12-23) instead of `v5`: a tag can be moved to other
code, a commit cannot. Considered: leaving the major version (updates arrive by
themselves, and so would anything else); the price is that a new release is taken by
hand.

**D94. A function with a large frame checks the stack where it is entered.** Compiled
code compares its stack pointer with a limit before a call, and the runtime keeps 256
KiB free below the limit (`MARGIN`). That was enough for the function that is called
only as long as its frame was small: a function with one string of 40,000 pieces has a
frame of 320 KB, and a program that called it without end died of a signal or, with a
larger frame, wrote into the heap before it said `stack overflow` (below the stack
there is no guard: on Linux the allocator's regions, by accident after a gap; on
AetherOS the heap at once). Now the compiler measures the frame of every function
after compiling it (Cranelift's frame layout). A frame may be 64 KiB, a quarter of the
margin (`LARGEST_FRAME`): the function called and, for a function value, the function
inside it are two such frames, and the runtime has the other half (it needs 9 KiB). A
function with a larger frame gets a second name for its code, and under its own name a
few instructions, written by hand, that compare where the frame would end with the
limit before anything is stored, and otherwise report `stack overflow` at the position
in `tarn_call_pos`. A call of a function value has always noted its position there; a
call by name of such a function now does too, and since the frame is known only after
compiling, compiled functions are kept until all are known and a function that called
one without noting is compiled again. Considered: Cranelift's own stack limit (a trap
without message or position, and only from a parameter) and stack probes (they need a
guard page and a signal handler, and AetherOS has neither); a check in the function's
first block (the code Cranelift makes may store an argument before it); the caller
comparing with the callee's frame (more code at those calls, nothing for function
values); noting the position before every call (every call pays); a compile error (the
interpreter runs such programs). Chosen because a program without such a function
compiles to the same bytes as before (`fib` is the same file, 0.078 s), and the rule
does not depend on what lies below the stack. On the way: `operand_vals` asked every
operand about every later one, 21 s for that string; it is one pass now.
`tests/frames.rs`, 5 s.

**D95. What a second reader found in the licence and CI commit and in `tarn run`, and
what was done about each.** D78's commit had no second reader until now (the one of
the benchmark commit read it too; what it found in the Lox programs is D97).

- *The cases the `aetheros` suite leaves out were printed where nobody sees them*: with
  `println!` inside a passing test, which `cargo test` keeps to itself, in CI too. D78
  had said they are "listed as before". They are 7 named cases and every case with a
  `.in` file, so giving a case a `.in` file took it out of the suite without a trace.
  Now each is a line `NOT RUN on AetherOS: ...` written the way a `SKIPPED` line is
  (`skip::say`), and so is the count of what ran and what was left out. They are not
  added to `TARN_SKIPPED` and fail nothing: they are not missing tools, and a warning
  that is there at every run is one nobody reads.
- *Under `TARN_MUST_RUN` a test that could not run failed before its line was written*,
  so the step of CI that shows the skipped tests said "No test was skipped." in a run
  that failed because of one. The line is written first.
- *A name in `TARN_MUST_RUN` that is no suite was accepted* (`editor`, `ALL`) and
  demanded nothing. It is an error now, at the first test that would skip. Considered:
  checking it in every test of every suite (a test that runs has no reason to read
  it).
- *CI*: `cargo test --locked`, since both `Cargo.lock` files are committed and a run
  that quietly took newer versions would test something else; `rustup toolchain
  install` without the `rustup show` in front of it, which installed the toolchain of
  AetherOS only by a behaviour its own warning calls deprecated; a new push no longer
  cancels a run on `main`. The apt packages and `stable` stay unpinned: the first is
  what the image is, the second is the point of that job.
- *The licence*: `editors/tree-sitter-tarn/src/tree_sitter/*.h` are tree-sitter's
  files, MIT, by another holder, and carried no notice. Its notice now lies beside
  them (the text of tree-sitter's `LICENSE` as release 0.23.2 has it), and the README
  says so. `LICENSE` itself stays the plain MIT text, which is what GitHub recognises.
- *`tarn run` panicked on an argument that is not UTF-8* (a file name, say), and the
  compiled program took it. Tarn's strings are bytes (D9), so the arguments of the
  program are now bytes on the way through `tarn` too; what `tarn` reads itself (the
  command, the file) must be text, and says so with status 2.
- *The backends disagreed about a closed pipe.* `prog | head -1`: the compiled
  program is ended by `SIGPIPE`; the interpreted one ran to its end, because Rust
  starts every program with that signal ignored and the interpreter does not look at
  what a write returns. Considered: making compiled programs ignore the signal too
  and go on (a program that writes a gigabyte to nobody), giving `write` an error
  that programs must handle (a change of the library for what every Unix tool leaves
  to the system). Chosen: `tarn run` sets the signal back to its default before the
  program starts, so both end the same way, status 141 in a shell. SPEC 15.

Not done: the corpus of `editors/tree-sitter-tarn/test/corpus` and whether `parser.c`
matches `grammar.js` are not checked by CI (they need the tree-sitter tool, D67);
with standard output and standard error in one file, where the error line lands among
200,000 lines of output differs between the backends (their buffers differ; each
stream by itself is the same).

**D96. A type has at most 10,000 parts, wherever it comes from.** Thirty bindings that
each pair the one before make a type of 2^31 parts without any recursion, and the
checker, which holds a type as a tree, built it until the memory was gone: 22 such
bindings took 19 s and 4.3 GB, 24 did not end in 16 GB. Now every written type, the
type of every expression, binding, lambda parameter and result, and of what a pattern
matches is counted when it is checked, and more than 10,000 parts is a compile error
at that place, the same for `check`, `run` and `build` (SPEC 16). The number is the one
the type arguments of an instance already had, so that there is one size for a type.
An unknown counts as one part until it is known; the types that still have unknowns
are watched, each with its number of parts and each unknown with the types it is in
and how many times, so that a binding adds to the numbers without going through any
type, and the place whose type gets too large is named with the place that made it so.
The unknown is given up as an error type, which ends the growth and the messages after
it: one error for a place. A declared type with type arguments in place is not built
where it would be too large (unknowns bound to the arguments stand in), and a message
shows 240 characters of a type and its size. The same number holds for the types
inside an instance, which are those of the generic declaration with the arguments in
place: a function that pairs its parameter 9,000 times passed the checker and ran on
the interpreter while the machine code took 11 GB and died. Considered: counting only
at the end of a body (the tree is built by then); going through the watched types
again at every binding (tried: cubic, 89 s where it was 12); a larger limit for the
types inside instances (two numbers, and the machine code pays by the same count); a
limit on all the parts of a program together (it would end the quadratic cases that
are left, and is a rule that ordinary programs would have to know). Checking
`apps/lox/lox.tarn` takes 1.5 to 2% longer (0.4 ms of 22).

**D97. The ports of Lox after their review: a local in its own initializer, the stack
of the C version, lengths, and how the three end.** A reviewer ran the three programs
on 60,000 scripts. (1) `{ var a = (a = 1); }` was resolved to a slot that does not
exist yet: the Tarn program stopped with an index error of its own and the ports with
a fault or wrong memory. The resolver now refuses an assignment to a local in its own
initializer as it refuses a read, with the same words, which is what clox does.
Considered: what jlox does (run it). That needs the slot before the initializer, a
push and a store more for every `var` in three evaluators, for an assignment nobody
can see: the declaration stores over it, and an initializer is an expression, so no
function is made in between. A global is looked up by name and stays a runtime error.
(2) The C version ran on the 8 MiB a process starts with and died where the others
answer. It now maps 1 GiB without reserving it and runs there in the same thread
(`makecontext`, `swapcontext`), as a Tarn program does. Considered: a thread, as in
the Python version (a second thread made the benchmark script about 4% slower in a
quick comparison, which would move the figure of C in Tarn's favour, and needs
`-pthread` on an older C library); a higher limit and a second start (needs `/proc`,
fails under a lower hard limit). Built with AddressSanitizer it stays on the first
stack, because that tool warns in every run with `swapcontext`. (3) Every count,
length, position and line in the C version is a `long`: an `int` gave `out of memory`
for a string of 2 GiB and read nothing of a script that long. (4) The words for a file
that cannot be read are the 16 of `std/world.tarn` in all three. The Python version
writes to descriptors 1 and 2 itself, with Tarn's buffer of 64 KiB, drops what the
system does not take, and lets the signals for a pipe nobody reads and for an
interrupt end it: before, it ended with a traceback and another status, and after an
interrupt ran the script to its end. (5) The scripts that need a deep stack, the files
that cannot be read and the output that cannot be written are cases of
`tests/ports.rs`, not scripts of `apps/lox/tests`: every script there also runs on
AetherOS with a stack of 8 MiB, where the Tarn program needs 4 to 8 times what the C
program needs, so a script that was too deep for the C version cannot run there.
(D90 says `bench/` holds programs of 20 to 60 lines; the Tarn files are 13 to 137.)

**D98. The runtime frees an object's fields by descriptor in a function of its own.**
`trees` got 3 to 5% slower with D85 (D91 accepted it): the loop that frees objects
gained a second way to find the references in an object, one descriptor per field,
for the few objects whose fields do not fit the bits of a mask. That way is now
`by_descriptors`, never inlined, and `tarn_decref` is 1,602 bytes instead of 2,158.
Measured with the same compiler and the two runtimes linked in turn, 25 runs each,
three rounds, fastest and median: before D85 0.401 to 0.405 s and 0.411 to 0.413 s;
with D85 0.419 to 0.425 and 0.429 to 0.434; now 0.405 to 0.416 and 0.420 to 0.424.
About half of the loss is back. `lox`, `words`, `sieve`, `nbody` and `fib` are within
1% either way (21 runs each). The table of `docs/BENCHMARKS.md` was not measured
again.

**D99. The type-size limit after its review: a limit on all instances together, one
error for one type, long types shown where they differ.** Seven findings on D96. An
unknown that was bound to another unknown had its list of places copied to it, 2 GB
for two hundred lines; it is now noted with the other in one step (`Holders::joined`)
and the lists are gone through when a type with parts arrives. The two limits on
instances, 100,000 of them and 10,000 parts each, multiply to more than any compiler
holds, and counting them took 4 GB for 547 bytes: the counting now holds each type
once (`Types` in `instances.rs`), and the type arguments of all instances together may
have 2,000,000 parts. That number is twenty parts for each of 100,000 instances, so
the older limit is still the one met first by ordinary code; the largest total in the
repository is 319,910, in the test that is there to be large, and 1,168 otherwise; and
the native compiler took at most 4.7 s and 464 MB just under it for the three shapes
measured (199 different flat tuples of 10,000 parts take 1.94 GB, as they did before
there was a limit), where 4,000,000 took 989 MB and 1,000,000 would have changed the error of the existing test for too many
instances. A type that is too large takes with it what is a part of it or would have
been known through it, and no more, so that it is one error and not four. A message shows a type of up to 1,000
characters whole, and two longer ones where they cannot be the same, in fewer than 400
characters, because the beginnings of two long types are mostly the same; a text that is cut is never
offered as something to write. The result of a call that is too large is not compared
with what is expected of the call, which took a minute, and unification holds what an
unknown stands for by a count and no longer copies it. The result of a function type
counts as a part also where it is not written, and the note that counts says `-> ()`.
Exhaustiveness stops at a row that matches everything and does not go twice into
constructors that leave the same rows; it stays exponential in general, and no rule of
the language was made for it. Not done, and decided so: sharing types (`Rc`) through
the whole compiler, which is the cure for one copy of a type per use of a local.

After its second review, by a reader who had not written it and found no wrong verdict
but messages of 238 KB: a message shows a long type in fewer than 400 characters,
however deep the place is that it is about. The place is where unifying the two types
stops (`Infer::texts` unifies them again with a record of the way and takes it back),
not where they are written differently, so a type against an unknown is no difference;
of a long way the inner levels are written and a note says how deep the place is; two
types that differ in how many types they have inside get a note with the two numbers;
a text is cut between names; a part that had its error is written `_`; and the note
that lists parameters has a bound as a whole. An unknown that is a part of a type
refused for its size is excused (`Infer::excuse`) and not given up: it is no error if
it stays unknown, and another type it is a part of is measured and reported like any
other. So are the unknowns of a type that meets one that had its error
(`Infer::meet_error`), which makes `[]` given to a variable, a parameter or a field of
a refused type the one error that SPEC 16 says it is. Nothing else is kept quiet: a
type that cannot be told for another reason is an error inside the reported expression
too, where the first version of this decision hid it. The instances of the standard
library are counted before those of the program, so the one that is too much is the
program's, and where the library needs it for something the program uses, the error is
where the program uses that. The comparison of `match` with trying every value knows
numbers, strings, a type without values and a type whose fields depend on its type
arguments; of five faults put into the shortcuts it fails for four at its default
rounds, and the fifth is no fault (the patterns compared are wildcards before one and
the same tail).
