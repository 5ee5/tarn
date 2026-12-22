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

