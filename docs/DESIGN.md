# Tarn: design

Tarn is a small, statically typed, compiled language for command-line tools and
systems-style programs. Source files end in `.tarn`. The toolchain is one binary, `tarn`.

This document records why the language looks the way it does. The exact rules are in
[SPEC.md](SPEC.md); when the two disagree, SPEC.md wins.

## Goals

1. **Readable first.** No semicolons, few keywords (23), one obvious way to write most things.
2. **Honest failure.** No null, no exceptions. Absence is `Option`, failure is `Result`,
   and `?` passes either one up. Bugs (overflow, bad index, failed `assert`) stop the program
   with a message and a source position instead of continuing with wrong data.
3. **Good error messages.** The compiler shows the line, points at the exact spot, says what
   is wrong and suggests a fix. It reports as many independent mistakes as it can in one run.
4. **Two backends that agree.** A tree-walking interpreter is the reference. A native backend
   compiles to x86-64 through Cranelift. Every test program must behave the same on both.
5. **Small enough to hold in your head.** One numeric tower (`Int`, `Float`), one string
   type, two collections, structs, enums, functions.

## Non-goals (version 1)

- Traits or interfaces. Equality, ordering, hashing and printing are defined structurally
  for every type instead (see "Universal operations").
- Threads, async, or a garbage collector. Memory is reference counted; cycles leak.
- Macros, operator overloading, inheritance, implicit conversions.
- Unsigned or sized integer types. `Int` is 64-bit signed; bytes are `Int` values 0–255.

## The idea of its own

The brief asks for one idea that shapes how programs are written. Three candidates:

### Candidate A: the world is a value

There is no ambient authority. No function can print, read a file, read the clock or start
a process unless it was handed a value that grants that power. `main` receives a `World`;
its fields (`out`, `fs`, `proc`, ...) are separate capabilities that can be passed on
one at a time. Because a world is an ordinary value, anyone can build a *sandbox* world
whose files, input and output live in memory, and run real program code against it.

```tarn
fn report(out: Out, n: Int) {      // can print, cannot touch files
  out.print("{n} lines")
}

test "counts lines" {
  let box = Sandbox.new()
  box.world.fs.write("a.txt", "one\ntwo\n")
  box.world.args.push("a.txt")
  main(box.world)
  assert box.output() == "2 lines\n"
}
```

### Candidate B: failures tell a story

Every `?` may attach context (`read(path) ? "loading config"`), and errors carry an automatic
trail of the source positions they passed through. A program that fails prints a readable
chain ("loading config: reading app.toml: no such file") without any hand-written wrapping.

### Candidate C: types with guards

A type may carry a condition: `type Port = Int where it > 0 and it < 65536`. Literals are
checked at compile time, other values at construction, which returns a `Result`. Once you
hold a `Port` it is valid, so validation happens once, at the edge.

### Comparison

| | A: world is a value | B: failures tell a story | C: types with guards |
|---|---|---|---|
| Shapes whole programs | Yes. I/O moves to the edges; signatures show what code can touch | Partly. It changes error handling only | Partly. It changes data modelling only |
| Cost in a 10-line script | One parameter (`w: World`) | None | None |
| Pays off in the toolchain | `tarn test` can run a whole tool against a scripted world, with no temp files and no mocking library | Better failure output | Fewer runtime checks |
| Fits both backends | Yes. It is ordinary values plus module privacy; almost all of it is written in Tarn | Needs a hidden error-trail representation in both backends | Needs compile-time evaluation and a second kind of type |
| Fits the AetherOS target | Yes. The world is the only place the platform shows through | Neutral | Neutral |
| Prior art | Capability languages (E, Pony, Austral), Roc platforms | Zig error traces, `anyhow` contexts | Ada subtypes, refinement types |
| Main risk | `w.out.print` is longer than `print` | Hidden cost and hidden state on every `?` | Scope: a small theorem prover wants to grow here |

### Decision: A

A is the only candidate that changes the shape of every program, and it turns the test
runner into something most small languages lack: command-line tools can be tested end to
end, in memory, in milliseconds. It also costs the implementation very little, because it
needs no new type-system machinery (see "How capabilities are enforced").

B and C stay out. B's useful core, adding context to an error, is covered by
`map_err`. C can be approximated by a struct with a private field and a checked
constructor.

The price is honest: hello world is `fn main(w: World) { w.out.print("hello") }`.

### How capabilities are enforced

No special rule in the type checker. Three ordinary rules do the work:

1. A struct with a private field can only be constructed inside its own module.
2. The capability types (`Out`, `In`, `Fs`, `Proc`, `Clock`, `Env`) are structs with private
   fields, defined in the standard module `std.world`.
3. The functions that really perform I/O are private to `std.world`.

So the only way to get an `Fs` is to be given one, and the only code that can reach the
operating system is the code inside those types' methods. `Fs.sub(dir)` and
`Fs.read_only()` return weaker versions of a capability to hand to code you trust less.
A restricted file system stays restricted whatever is in its directory: the system
itself refuses a symbolic link that leads out (SPEC 14.6).

One deliberate hole: `debug(x)` writes to standard error from anywhere, and `panic` and
failed checks report there too. They are for diagnosing a program, not for its output.

## Language choices

**Braces, newlines end statements.** Indentation-sensitive syntax is pleasant to read but
makes error recovery, formatting and the tree-sitter grammar harder. Braces with
newline-terminated statements keep the page quiet without those costs. A line continues
when it ends in an operator or comma, or when the next line starts with `.` or a binary
operator.

**Capital letters carry meaning.** Types and enum variants start with an upper-case letter,
everything else with a lower-case one. This is enforced by the lexer. It removes the
classic ambiguity in patterns (`None` is a variant, `none` is a new binding) and lets
`Stack[Int].new()` parse without lookahead tricks.

**`let` and `var`.** `let` bindings never change. `var` bindings can be reassigned. Struct
fields are immutable unless declared `var`. Lists and maps are mutable objects.

**Structs are references.** A struct value is a reference to a counted heap object, as in
Swift classes or Python. Assignment shares; it does not copy. This is the simplest model
that supports graphs, environments and other linked structures.

**Enums carry data and `match` must be exhaustive.** The compiler names the missing cases.

**Methods without `impl`.** `fn Point.len(self) -> Float` declares a method;
`fn Point.origin() -> Point` (no `self`) declares an associated function. There is no
`impl` block and no `self` keyword in the grammar beyond that parameter position.

**Variants are found by type.** `Number(1.0)` works even when two enums both have a
`Number` variant, as long as the expected type is known. Otherwise the compiler asks for
`Expr.Number(1.0)`.

**Closures capture by value, and only `let` bindings.** A closure copies the values it
uses when it is created. Capturing a `var` is a compile error with a suggestion, because
the alternative (hidden shared boxes) surprises people and complicates reference counting.
Shared mutable state goes in a struct field or a list.

**Universal operations.** `==`, `<`, hashing (for map keys) and conversion to text
(`"{x}"`, `str(x)`) work on every type and are defined structurally. This replaces the
traits a larger language would need for `Eq`, `Ord`, `Hash` and `Display`, and it means
generic code needs no bounds. The cost is that a type cannot customise them.

**Generics without bounds.** `fn first[T](xs: List[T]) -> T?`. A generic function can move
values around, compare them, hash them and print them, and nothing else.

**Integers trap.** `+ - * / %`, negation, `abs` and conversions stop the program on
overflow. `wrap_add`, `wrap_sub` and `wrap_mul` are there for hashes and checksums.

**Strings are bytes.** `Str` is an immutable byte string, conventionally UTF-8. Indexing
gives a byte as an `Int`. `chars()` decodes code points when they are needed. This keeps
file contents, arguments and paths lossless.

## Memory

Automatic reference counting. Every heap object (string, list, map, struct, enum value,
tuple, closure) has a count; the object is freed when it reaches zero, and its children
are released in turn (iteratively, so long lists do not overflow the stack).

**Cycles leak.** Two objects that refer to each other are never freed. There are no weak
references in version 1. In practice: trees and DAGs are fine; a doubly linked list or a
parent pointer leaks unless you break the cycle before dropping it. `TARN_LEAKS=1` makes
a native program report objects still alive at exit.

Counting is not atomic; Tarn has no threads.

## Implementation

```
source ──lexer──> tokens ──parser──> AST ──checker──> HIR ──┬─> interpreter
                              │                             └─> Cranelift ─> object ─> ld
                              └──> formatter, language server
```

- **Lexer and parser** are hand-written. The parser recovers at statement and item
  boundaries so one mistake does not hide the others.
- **Checker** resolves names, infers types (unification inside one function body; function
  signatures are always written out), checks exhaustiveness, and lowers to **HIR**: a typed
  tree in which names are resolved, lambdas are lifted, and sugar (`for`, `?`, `if let`,
  string interpolation) is expanded.
- **Interpreter** walks HIR with dynamically tagged values. It is the reference: when the
  backends disagree, the interpreter is presumed right until SPEC.md says otherwise.
- **Native backend** monomorphises generic functions, then emits Cranelift IR. A value is
  one 64-bit word (an `Int`, a `Float`, or a pointer to a heap object), or up to four
  words for a small tuple or enum, whose parts lie wherever the value is instead of in an
  object of their own (`docs/VALUES.md`). Type descriptors emitted as data tell the
  runtime how to free, compare, hash and print each type.
- **Runtime** is a small `no_std` Rust library (allocator, reference counting, strings,
  lists, maps, formatting, system calls) linked statically into every program. On Linux it
  uses raw system calls, not libc, so the output is a static executable. The same runtime
  builds for AetherOS with a different system layer, which calls that system's C library.
- **Standard library** is written in Tarn on top of a few dozen intrinsics, and is the same
  code on both backends.

## Testing strategy

- Snapshot tests for diagnostics.
- Every program under `tests/` runs on both backends; output and exit code must match each
  other and the recorded expectation.
- Fuzzing: random bytes and mutated programs must never crash the lexer, parser or checker;
  generated well-typed programs must behave the same on both backends.
- Native programs run under the runtime's leak and double-free checker.
