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
