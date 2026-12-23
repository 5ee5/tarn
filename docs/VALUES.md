# Small values without the heap

How Tarn's native code represents `Option`, `Result` and small tuples: what was
compared, what was measured, what was chosen, and how the chosen design treats generics,
closures, lists, maps, pattern matching and reference counting. Sections 1 to 7 were
written before the implementation and are left as they were; the last section records
how the implementation went.

**State: implemented.** Sections 1 to 4 are measured, 5 is the choice, 6 the design,
7 the steps, 8 what the steps turned out to be.

## 1 The problem

In native code every value is one 64-bit word (D53): a number, or the address of an
object that starts with a reference count and a type description. A variant without
fields is its index, so `None` costs nothing. Everything else that has parts is an
object: `Some(x)`, `Ok(x)`, `Err(e)` and every tuple are 32 bytes or more from the
allocator, written once, read once or twice, and freed.

That is a high price for values whose whole purpose is to carry one or two other values
a short way: out of a function and into the `match` or `?` that takes them apart. How
often it is paid, counted in the eight programs used throughout this document (the five
of `bench/`, the Lox interpreter of `apps/lox` running a script of loops, calls, closures
and objects, `apps/jsonfmt` on a 3.7 MB document, `apps/grep` on a 19 MB file):

| objects made | Option | Result | tuple | all objects |
|---|---|---|---|---|
| fib, sieve, nbody | 0 | 0 | 0 | 18 to 25 |
| trees | 0 | 0 | 0 | 14,985,937 |
| words | 1 | 4 | 29,568 | 2,371,168 |
| lox | 2,414,844 | 11,177,472 | 2,043,308 | 23,244,300 |
| jsonfmt | 139,986 | 719,597 | 270,002 | 5,862,266 |
| grep | 2 | 31 | 0 | 166,882 |

In the two programs that are written the way Tarn asks programs to be written, with
`Result` for every failure and `Option` for every absence, these values are most of what
the allocator does: two objects in three in the Lox interpreter, one in five in the JSON
formatter. The Lox interpreter builds a `Result[Value, Failure]` for every expression it
evaluates, 8.5 million of them, and each lives for a few instructions.

## 2 What a box costs

One object of these kinds, built, taken apart and let go in a loop of 300 million
rounds, against the same loop without it (an idle machine, the fastest of three runs):

| ns per object | today | freed by compiled code | allocated and freed by compiled code |
|---|---|---|---|
| `Some(Int)` | 15.5 | 10.5 | 3.9 |
| `Ok(Int)` from a call | 12.5 | 10.2 | 3.5 |
| `(Int, Int)` | 14.5 | 9.9 | 3.7 |
| `(Str, Int)` | 17.3 | 12.1 | 4.4 |

"Freed by compiled code" releases the fields and frees the block without the runtime's
walk through the type description; the third column also allocates from a list of free
blocks of one size, in line. So a box costs 12 to 17 ns today and could cost 4. In the
Lox interpreter `tarn_decref` is 21% of the time and allocation 9%.

## 3 The designs

Four ways to stop paying, from the least change to the most. For each: what it does,
what it leaves allocated, and what it means for the six places where a value can be.

### A. Keep the boxes, make them cheaper

Nothing changes in what a value is. The allocator, the counting and the freeing get
shorter paths for small objects that hold nothing counted, or allocation is emitted
inline.

- *Generics, closures, lists, maps, pattern matching, reference counting*: unchanged.
- *Left allocated*: everything. The gain is bounded by the time allocation and freeing
  take today, and the memory traffic stays: every `Ok(x)` is still written to the heap
  and read back.

### B. One word: encode the variant in the word itself

A value stays one word, and the variant is put where the word has room. `Some(p)` of a
pointer is `p` itself and `None` a small number that no pointer equals; `Ok(p)` is `p`
and `Err(q)` is `q` with a low bit set, since objects are aligned to 16 bytes.

- *Generics*: generated code is monomorphic, so it knows at every place whether a type
  is encoded. The runtime learns it from the type description.
- *Closures, lists, maps*: unchanged, a value is still one word everywhere.
- *Pattern matching*: a comparison and a mask instead of a load of the tag.
- *Reference counting*: every count operation on such a value must first find the
  pointer in it (strip the tag, skip the small numbers).
- *Left allocated*: every `Option` or `Result` whose payload needs all 64 bits (`Int`,
  `Float`), and every tuple. `Option[Int]` (`find`, `index_of`, `to_int`) and
  `Result[Int, Str]` are among the most common types in the library.

### C. Several words in registers, a box only in memory

An `Option`, a `Result` or a small tuple is two or more words while it is a function
result, an argument or a local: a tag and the payload, or the parts of the tuple. It is
made into an object only when it is stored into another object or handed to the runtime.
The layout of objects, the type descriptions and the runtime stay as they are.

- *Generics*: the number of words of a type is known per instance; a generic function
  has a different signature for each list of type arguments, which it already has a
  different body for.
- *Closures*: a captured value is stored, so it is boxed when the closure is made and
  unboxed when the closure runs. The signature of a function value follows from its
  type.
- *Lists and maps*: elements are stored, so they are boxes: `xs.push((a, b))` allocates
  as today, and `xs[i]` copies the parts out of the box.
- *Pattern matching*: on the words, with no load.
- *Reference counting*: per part; which parts of a `Result` are counted depends on the
  tag.
- *Left allocated*: one object per store into the heap. A value that is stored twice is
  boxed twice, and a value that moves from one list to another is unboxed and boxed
  again, where today it is a pointer that is copied: this design can allocate more than
  today.
- Two representations of every such type, and a conversion wherever they meet.

### D. Several words everywhere

A value of such a type is its words wherever it is: in registers as in C, and also in
the object that holds it. A struct field of type `Int?` is two words of the struct; a
`List[(Str, Int)]` is one block of pairs; a closure that captures a `Result` has both
words in it. There are no objects of these types at all.

- *Generics*: as in C, per instance. `List[T].push` is compiled for the size of `T`.
- *Closures*: captured values lie in the closure object, each with its own number of
  words.
- *Lists*: a list knows the size of its elements; indexing multiplies by it.
- *Maps*: `Map` is written in Tarn on lists, so it follows from lists: the keys and the
  values of a `Map[Str, (Int, Int)]` are two flat lists.
- *Pattern matching*: on the words, with no load, also when the value comes out of a
  list or a field (the load is of the words themselves).
- *Reference counting*: per part, as in C. Copying such a value out of a list counts
  its parts up instead of counting one object up.
- *Left allocated*: nothing of these types.
- One representation per type. The price is that "a value is one word" stops being true
  for the code generator and for the runtime's lists, descriptions and universal
  operations.

## 4 Measurements

Three prototypes were built, each passing the whole test suite, and one program was
rewritten by hand. Objects left, of all kinds, as a share of today's:

| | B one word | C registers | never a box (counted) |
|---|---|---|---|
| lox | 41.5% (9,652,054) | 37.5% (8,726,038) | 32.7% |
| jsonfmt | 87.7% | 85.3% | 80.7% |
| words | 100% | 100% | 98.8% |
| others | 100% | 100% | 100% |

What each leaves in Lox: B all 2,043,308 tuples and every `Option` or `Result` of an
`Int` or `Float`; C the 1,117,325 `Option[Env]` in struct fields. All of Lox's tuples
are `(Value, Value)` built only to be matched (`match (a, b)`), which any design can
avoid.

Seconds, fastest of seven runs on an idle machine (peak memory unchanged but for the
allocator that never frees: 498 MiB in Lox instead of 20):

| | today | A cheap boxes | A never free | B one word | C results only | C registers |
|---|---|---|---|---|---|---|
| lox | 1.222 | 1.066 | 1.110 | 1.056 | 1.021 | 1.015 |
| jsonfmt | 0.485 | 0.476 | 0.470 | 0.472 | 0.473 | 0.466 |
| trees | 0.415 | 0.410 | 0.388 | 0.410 | 0.414 | 0.414 |
| words | 0.423 | 0.418 | 0.425 | 0.419 | 0.416 | 0.412 |
| grep | 1.015 | 0.993 | 1.005 | 0.983 | 0.998 | 0.999 |

fib, sieve and nbody do not move (0.07, 0.29, 0.14). So A, B and C are each worth 13
to 17% in Lox, 2 to 4% in jsonfmt, and nothing elsewhere.

The Lox interpreter rewritten by hand so that no `Option`, `Result` or tuple is made
(sentinels, a failure kept in a field, nested matches): 0.731 s against 1.217 s, 40%
less, with 7.6 million objects instead of 23.2. That is more than the objects cost,
because the code that wraps and unwraps them goes too; it is an optimistic bound for
any design here.

Where C costs: a value that is boxed whenever it is stored is boxed again at every
store. Counted over the workloads, `words` would make 810,746 tuples instead of 29,568
(its merge sort moves pairs between lists), and a sort of 200,000 `(Str, Int)` pairs
takes 2.62 s that way against 1.37 s today; with the pairs laid flat in two lists it
takes 1.49 s. C as prototyped also boxes a tuple key twice per `Map` lookup.

Both B and C lose the identity of these values: `same(a, b)` on two options differed
between the backends in 3 of 4,000 generated programs under B. Any design but A needs
SPEC 10.1 to say that tuples and enum values have no identity.

## 5 The choice

**D, for values of at most four words.**

- **A** is the smallest change and gets most of the time that B and C get (1.066 s in
  Lox against 1.056 and 1.015). But every object is still made, written and read back,
  and the hand-written Lox shows that most of what there is to gain is not the
  allocator: 0.731 s. A can also be had later, on top of any other design, for the
  objects that remain.
- **B** is cheap to build (the prototype is 360 lines) and leaves boxed exactly the types
  the library uses most: `Int?`, `Result[Int, Str]`, every tuple. It also spends the
  spare bits of a pointer once and for all.
- **C** removes the most for the least change to the runtime, and it is the only design
  that can make a program slower than today: a value is boxed again at every store
  (`words` 27 times as many tuples, the sort of pairs 1.9 times the time). It has two
  representations of every type and conversions where they meet, and each conversion
  is a place for a reference count to go wrong.
- **D** has one representation per type, no case that allocates more than today, and
  it is the only design in which a `List[(Str, Int)]` or a struct field of type `Int?`
  costs no object either. Its price is paid once, in the compiler and the runtime, not
  by programs: lists with elements of several words, type descriptions with a size,
  universal operations that read words in place.

D was not prototyped; that would have been the implementation. What is known about it:
it makes no object of these types at all, so the counts are those of the last column of
the table above (33% of today's objects in Lox, 81% in jsonfmt); in registers it is C,
whose prototype measured 1.015 s in Lox; and unlike C it has no boxes left to make at
stores. Section 8 records what it turned out to be.

Four words, because "small" needs a number: a value of up to four words is passed in
registers, a copy of it is at most four count operations, and the measurements have no
type between five and eight words that matters. Larger tuples and enums stay objects.

The same design covers every enum that is small and does not contain itself, not only
`Option` and `Result`: an enum of the program's own (`Value` in the Lox interpreter,
`Json`, a token) is made and taken apart as often. It is the last step, after the
three kinds this document set out to remove, and it is measured separately.

## 6 The chosen design

The rule that replaces "every value is one word" (D53):

> **A value of type `T` is `size(T)` words, wherever it is:** in a parameter, a result,
> a local, a field, a captured variable, an element of a list.

### 6.1 Sizes

| Type | Words |
|---|---|
| `Int`, `Float`, `Bool`, `()` | 1 |
| `Str`, `List[T]`, `Map[K, V]`, a struct, a function | 1: the address of an object |
| a tuple `(A, B, ...)` | `size(A) + size(B) + ...` |
| an enum that is laid flat | 1 + the most words any variant's fields need: the variant's index, then the fields of whichever variant it is |
| any other enum | 1: the address of an object, or the index of a variant without fields |

with one exception: a tuple or enum that would be more than **4 words** is one word
instead, the address of an object, as all of them are today. Inside that object the
same rule applies to its parts. So `(Int, Str)` is 2 words, `(Int, Str)?` is 3,
`Result[(Float, Float, Float), Str]` is 4, and a tuple of five `Int` is an object with
five words in it.

An enum is laid flat if it has a variant with fields and does not contain itself.
"Contains" follows the fields through tuples and through the type arguments of other
enums, and stops at lists, structs and functions, which are addresses: `Json` is flat
though an array is a `List[Json]`; `enum Expr { Num(Float), Add(Expr, Expr) }` is not,
and neither are two enums that contain each other. This is a property of the
declaration, so every instance of an enum has the same kind of representation, and
only its size depends on the type arguments. An enum of variants without fields is one
word, the index, as today. `Option[T]` is `1 + size(T)` words and `Result[T, E]`
`1 + max(size(T), size(E))`.

Words of a flat enum that the variant at hand does not use are 0. A value can
therefore be copied and compared for identity word by word, and a word that is an
address in one variant and unused in all others can be counted without looking at
the index.

Structs stay objects: a struct can be changed through any reference to it, so it has to
be one thing in one place.

### 6.2 Generics

The native backend compiles one instance of a function per list of type arguments (D52),
so every type in generated code is concrete and `size` is a number at every place: the
signature of `first[T](xs: List[T]) -> T?` has one result word more for `T = (Int, Int)`
than for `T = Str`. Nothing is decided at run time, and there is no type-erased path
that would need a box. The rule of SPEC 5.7 already guarantees that the instances are
finitely many.

### 6.3 Functions, locals and closures

A parameter is `size` words of the signature, a result is `size` result words, a local
is `size` variables of the code generator. Up to two result words come back in
registers; for three and four Cranelift passes a hidden address of a piece of the
caller's stack. Calls from the runtime into compiled code (`main`, tests, the three
`Map` functions) have one-word parameters and results and are not affected, and no
function of the runtime takes or returns a value of these types.

A lambda's captured values lie in its closure object one after the other, each `size`
words; the description of the closure lists them, so that freeing the closure releases
the parts of a captured `Result`. A function value is called through its type, which
gives the words of its parameters and result; the wrapper that makes a named function
a value has the same signature.

### 6.4 Objects, lists and maps

A struct, a variant with fields of an enum that is not flat, a tuple that is too large,
and a closure hold their fields one after the other, each `size` words. The offset of a
field is the sum of the sizes before it; the description of the type gives the sizes to
the runtime.

A list is a length, a capacity and one block of `capacity × size(T)` words. `xs[i]`
reads `size(T)` words at `i × size(T)`. The functions of the runtime that work on lists
(`new`, `push`, `take_last`, `truncate`, freeing) take the element's size from the
list's description. A `List[(Str, Int)]` of a million entries is one block of 16 MB
where it was a block of 8 MB and a million objects of 32 bytes.

`Map` is written in Tarn and keeps its keys and its values in two lists, so it needs
nothing of its own: a `Map[(Int, Int), Str?]` has a flat list of pairs and a flat list
of options, `map.entries()` is a flat list of pairs, and hashing a key that is a tuple
goes through the universal `hash`.

### 6.5 Pattern matching

A pattern is checked against words. `Some(x)` compares the first word with the index of
`Some` and binds `x` to the rest; `(a, _, c)` binds words; nested patterns take
sub-ranges. Nothing is loaded, wherever the value came from: the load happened when the
value was read out of its list or field, and it was a load of the parts themselves.

`match (a, b) { ... }`, which is all the Lox interpreter's two million tuples, builds
nothing: the tuple is the words of `a` and of `b`.

### 6.6 Reference counting

The rules of D55 hold word for word with "value" read as "all the words of a value": a
function borrows its arguments and returns an owned result; reading a local borrows;
storing takes a reference. Taking or releasing a reference to a flat value means doing
so for each of its parts that is counted: both `Str` of a `(Str, Str)`, the payload of
a `Some`, and for a `Result[Int, Str]` the payload only if the index says `Err`. That
is a test of the index in front of the count operation, and it replaces the count
operation on the box. Where every variant has an address or nothing in a word
(`Str?`, `Result[Str, List[Int]]`), there is no test: an unused word is 0, which is
not an address.

A value of these types can no longer be freed twice or leaked as a whole, only its
parts can, and `TARN_LEAKS=1` checks them as before.

There is one thing a box gave for free: copying the value was one count operation
whatever was inside. Copying a `(Str, Str, Str)` out of a list is now three. The limit
of four words bounds it.

### 6.7 The universal operations

`==`, ordering, hashing and text of a flat value are done by the runtime from the
type's description, as for every other type, on the words where they lie: generated
code puts the value into a slot of its stack and passes the address, and inside a list
or an object the runtime reads the words in place. The results are the same as before,
to the byte: `(1, "a")` still prints as `(1, "a")` and `None < Some(3)` is still
decided by the order of the variants.

### 6.8 Identity

One rule of the language cannot survive: SPEC 10.1 said that `same(a, b)` is true when
`a` and `b` are the same object, and that every evaluation of a tuple or of a variant
with fields makes a new object, so `same((1, 2), (1, 2))` was false while `same(p, p)`
was true. A value that is not an object has no identity to compare. This is not
particular to this design: every design above except A loses it, B included (`Some(p)`
*is* `p`), and the prototype of B differed from the interpreter in 3 of 4,000 generated
programs for this reason alone.

The rule becomes: **values that cannot change have no identity.** `same` on a tuple or
an enum value compares the parts with `same`, as it already did for the bytes of a
string. Identity remains where it can be observed in another way, by changing the
object: lists, maps, structs, and function values. This holds for all tuples and all
enums, flat or not, so that what `same` says does not depend on how a type happens to
be represented, now or later. The interpreter is changed to match (D81).

### 6.9 What does not change

The interpreter keeps its own representation and stays the reference. The text of
every value, every error message, every exit status is the same. Programs for AetherOS
use the same runtime code. The two limits of SPEC 16 that came from the old
representation (4096 variants per enum, no object below address 4096) stay, since
enums that are not flat still use them.

## 7 Steps

Every test green after each, and each its own commit:

0. `same` compares tuples and enum values part by part, in both backends; a test
   program of small values in every place a value can be
   (`tests/run/refs/small_values.tarn`); the program generator learns pairs, triples,
   options and results of them, wide tuples, and all of them in fields, lists, maps and
   closures.
1. The code generator and the runtime learn values of several words, with every type
   still one word: descriptions carry a size, lists an element size, the universal
   operations read words in place. No program behaves or performs differently.
2. Tuples of up to four words are laid flat.
3. `Option` and `Result` are laid flat.
4. Every other enum that is small and does not contain itself.

## 8 How it went

All five steps are in, each its own commit with every test passing, and the design of
section 6 is what was built. What follows is what the document could not know.

### 8.1 What it gave

Objects made in one run (counted with a counter in the allocator that is not part of
the runtime):

| | before | tuples, `Option`, `Result` flat | every small enum flat |
|---|---|---|---|
| Lox interpreter, `bench.lox` | 23,244,300 | 7,608,676 | 3,396,103 |
| jsonfmt, a 20 MB document | 5,862,266 | 4,732,681 | 4,382,900 |
| `bench/words` | 2,371,168 | 2,341,595 | 2,341,595 |

What Lox still makes are its environments (1.1 million), lists of values (1.3
million), lists of numbers and strings (0.6 million), and its functions, instances and
maps: structs and lists, which are objects by section 6.1. Section 5 expected 33% of the objects
to remain in Lox after `Option`, `Result` and tuples; it is 33%, and 15% with `Value`.

Seconds, the fastest of seven runs, for the eight programs of section 4, built by the
compiler before the work and after each step (the last column includes what the
review of 8.6 changed):

| | before | step 1: one word | step 2: tuples | step 3: `Option`, `Result` | step 4: every small enum |
|---|---|---|---|---|---|
| fib | 0.078 | 0.093 | 0.080 | 0.075 | 0.070 |
| sieve | 0.284 | 0.282 | 0.281 | 0.273 | 0.281 |
| nbody | 0.146 | 0.148 | 0.143 | 0.147 | 0.147 |
| trees | 0.419 | 0.405 | 0.390 | 0.392 | 0.438 |
| words | 0.423 | 0.424 | 0.428 | 0.425 | 0.422 |
| Lox | 1.219 | 1.224 | 1.196 | 0.983 | 0.976 |
| jsonfmt | 0.489 | 0.476 | 0.478 | 0.450 | 0.454 |
| grep | 1.015 | 0.985 | 0.990 | 0.988 | 1.002 |

Lox is a fifth faster and jsonfmt 7%; peak memory is the same or a little less
(jsonfmt 170 MiB for 178). The programs that have none of these values in their loops
do not move, with two exceptions that are not what they look like:

- **fib, step 1: 0.093 s.** It did not repeat: 0.071 to 0.080 s in three other
  measurements of the same executable. A run that was disturbed.
- **trees, last column: 0.438 s, 5% slower than before the work** and 12% slower
  than the step before it. This one repeats (0.426 and 0.443 s in two more rounds of
  fifteen runs, against 0.396 and 0.401 s for step 4 before the review's changes).
  The machine code of everything `trees` runs in its loop is the same in both
  executables, instruction for instruction: `build`, `count`, the allocator and
  `tarn_decref`. What differs is `main`, which became shorter, and with it the address
  of everything behind it. So the time of `trees` depends on where its code happens to
  lie, by a tenth, and a change that touches none of it can move it either way. That is
  a weakness of the measurement and perhaps of the code generator (functions are not
  aligned); it is open, and `docs/BENCHMARKS.md` is where it is followed up.

Against the bounds of section 4: the registers-only prototype (C) ran Lox in 1.015 s,
this in 0.976 s. The Lox interpreter rewritten by hand so that it makes none of these
values ran in 0.731 s: not making a value is still cheaper than carrying it in three
words. Where the difference goes was not measured.

### 8.2 Step 1 was not free at first

Step 1 teaches the compiler and the runtime values of several words while every type
is still one, and was to change nothing. It made three programs slower: `trees` by
10%, `sieve` by 4%, `grep` by 3%. Three causes, all in the runtime, all mended in the
same step:

- Freeing an object walked its fields through a closure that kept the list of objects
  still to free in memory. The walk now returns it, and the path for a field of
  several words is a function of its own that the common path does not pay for.
- The walk read two words of the type's description for each field. A description now
  has a **mask**, one bit per word that is a reference; each variant of an enum has its
  own. Descriptions without one (a reference beyond the 63rd word, or a flat enum
  inside with a word that is a number under one index and a reference under another)
  take the slow walk.
- `List.push` in the runtime carried the code that grows the list in its fast path
  (121 instructions where there were 46). Growing is a function of its own again.

After that, step 1 is as fast as the compiler before it or a little faster (the
column "one word" below).

### 8.3 Counting a flat enum

Section 6.6 says that counting a `Result[Int, Str]` tests the index first. For an enum
of the program's own with six variants that was a chain of five tests in front of
every count operation, and with every small enum flat the Lox interpreter was *slower*
than with only `Option` and `Result` (1.12 s against 0.97 s). Now each word of the
value is looked at by itself:

- a reference in every variant that has the word, unused in the others: counted
  without a test (an unused word is 0);
- a number in every variant: nothing;
- a reference in some and a number in others: one test of a bit, in a constant that
  has a bit per variant, shifted by the index.

Only an enum that has another such enum inside it, whose words mean different things
under different indexes of both, still takes the chain. With that, flat enums are the
faster choice in Lox as well.

### 8.4 What differs from section 6

- **Results of three and four words** come back through a piece of the caller's stack
  whose address Cranelift passes (its setting `enable_multi_ret_implicit_sret`), as
  section 6.3 said; that is a store and a load for each word and the reason `(Int, Str)?`
  is not as cheap to return as `Str?`.
- **Lists of flat elements** are pushed to and popped from by generated code: the
  runtime only makes room (`tarn_list_reserve`) or lowers the length
  (`tarn_list_drop_last`), since it has no way to take or return several words.
- **Universal operations** have two entries each in the runtime, one for a value that
  is one word and one for an address of several. `==` on a flat value whose words are
  all numbers that are not floats is compared word by word in generated code and never
  reaches the runtime.
- **A place that is never reached** (after `return`, `panic`, a `break`) but is
  compiled still needs as many words as its type says; the code generator fills them
  with zeros, where one zero was enough before (`tests/run/refs/flat_stop.tarn`).
- The bit tests have a width: a flat enum with more than 64 variants is counted by the
  chain of tests of 8.3, and an object with a reference beyond its 63rd word is freed
  by the slow walk. Neither occurs in the programs here.

### 8.5 What was not done

- **A tuple literal larger than four words in `match`** is still built to be taken
  apart: `match (a, b, c)` with three options is seven words and so an object.
- **Borrowing the parts of a borrowed value.** Reading a part of a flat tuple that is
  not owned takes a reference to the part, where the box before made it a load.
- **Returning four words in registers.** Cranelift's `tail` calling convention has
  more registers for results; not tried.
- **Cheaper boxes** for what is still an object (design A): it can still be had on top
  of this, as section 5 said.
- Structs stay objects, as section 6.1 says, whatever their size.

### 8.6 The review

A second reader, who had not written the code, was given the commits and asked to
break them. About 850 random programs of its own and forty written by hand found no
wrong output, no leak and no object freed twice in any program that compiled. It found
three faults that the series had made, all mended, each with a test:

- **An expression that never finishes where a flat value is expected**
  (`let found: Str? = todo()`, `c.pair = panic("stop")`) made the compiler itself stop
  with an internal error: such an expression is one word, the place wanted two. Every
  expression now yields as many words as its type says
  (`tests/run/refs/flat_never.tarn`). `flat_stop.tarn` had only tried it inside a
  tuple and a variant.
- **A value passed to the runtime by its address** got a piece of the stack of its
  own each time, so a function with thousands of comparisons of flat values had a
  frame larger than the room the stack check leaves, and ran into the end of the stack
  where it should have said `stack overflow`. A function now has three such pieces,
  whatever its length. This also mends the one place the old compiler had the same
  fault (a string of three or more pieces, thousands of times in one function).
  That made these frames small; it did not make a large frame harmless, and one
  string of 33,000 pieces, or that many values alive at once, still has one. Since
  then a function whose frame is larger than 64 KiB, a quarter of that room, is
  entered through a check that takes the size of the frame into account, and says
  `stack overflow` at the call (`LARGEST_FRAME` in `src/native/mod.rs`,
  `tests/frames.rs`).
- **The chain of tests of 8.3** is as much code as the enum has variants, at every
  copy: a program with a 200-variant enum compiled for a minute to 12 MB. Beyond eight
  tests and count operations, the value is now counted by the runtime from the type's
  description (`tarn_incref_at`, `tarn_decref_at`; `tests/run/refs/flat_many.tarn`);
  that program compiles in a quarter of a second to 227 KB, as before the series. No
  type of the programs measured here comes near the limit (the most is 5, for
  `Result[Flow, Failure]` in the Lox interpreter).

What it costs, measured by the same reader's programs: an enum of more than 64
variants with a number in some and a string in others is copied 20 million times in
0.37 s, where a box took 0.12 s; with 64 variants or fewer, 0.10 s.

It also found two faults that were there before, in the checker, mended with the others
(D86): a function without a result whose body is `=> match ...` returned the value
of the arm (SPEC 5.1 says `()`), and a `match` on a `Result[Int, Void]` both asked for
its `Err(_)` arm and refused it.

Left as they are: a function with 700 locals of several words each compiles three times
slower than before (20 s against 7 s), because each word is a variable of the code
generator; a `match` of 4,096 arms takes five minutes to compile, before and after.
