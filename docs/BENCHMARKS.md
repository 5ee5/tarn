# Benchmarks

Six programs, each written three times: in Tarn, in C and in Python. The sources are in
`bench/`, and `python3 bench/run.py` builds them, runs them, checks that all versions of
a program print exactly the same, and prints the tables below.

| Program | What it stresses |
|---|---|
| `fib` | calls: `fib(35)` the slow way, 30 million calls |
| `sieve` | a loop over a list: the primes below 10 million |
| `nbody` | floating point and fields: five bodies, 500,000 steps |
| `trees` | allocation: 22 million tree nodes built and dropped while one large tree stays alive |
| `words` | strings and a map: the words of a 19 MB file counted and sorted |
| `lox` | a larger program: an interpreter for the language Lox runs a script |

The first five are 13 to 137 lines of Tarn. The sixth is the application in `apps/lox`,
1,500 lines: a scanner, a parser, a resolver and an evaluator that walks the syntax
tree. It runs `bench/lox.lox`, a script with about 320,000 calls, 440,000 turns of
loops and 100,000 objects. `bench/lox.c` (2,000 lines) and `bench/lox.py`
(1,400 lines) are the same program part for part, with the same data structures; each
prints what the Tarn program prints, with the same errors and exit status, for the 46
scripts of `apps/lox/tests` too (D90). `cargo test` holds them to that
(`tests/ports.rs`): it builds the C version with `-Wall -Wextra -Werror`, runs the
three on those scripts, on `bench/lox.lox`, on four scripts that nest too deep for
the 8 MiB of stack a process starts with, on files that cannot be read and with
output that cannot be written, and fails if a byte of output, of the errors or the
exit status differs.

The three agree on the scripts that were tested, and on any script as long as none of
them runs out of its own stack. Each runs on a stack of 1 GiB, and the Tarn program
needs the most of it for the same script: with 300 additions nested around a call
that is 2,999 calls deep, or a million nested parentheses, it stops with Tarn's own
`runtime error: stack overflow` and exit status 101 where the other two still answer.

## Results

Machine: Intel(R) Xeon(R) CPU E5-2680 v4 @ 2.40GHz, Linux 7.3.10-gentoo.
Compilers: gcc (Gentoo 16.2.1_p20260926 p1) 16.2.1 20260926; Python 3.14.10; tarn built with `cargo build --release`.
Each number is the fastest of 5 runs of the whole process.

Time in seconds, and how many times the time of C:

| Program | C (gcc -O2) | Tarn, native | Tarn, interpreter | Python |
|---|---:|---:|---:|---:|
| `fib` | 0.019 | 0.078 (4.1x) | 5.212 (276.2x) | 1.678 (88.9x) |
| `sieve` | 0.048 | 0.180 (3.8x) | 5.339 (112.1x) | 1.810 (38.0x) |
| `nbody` | 0.038 | 0.130 (3.4x) | 7.816 (204.6x) | 4.764 (124.7x) |
| `trees` | 0.473 | 0.418 (0.9x) | 9.466 (20.0x) | 3.013 (6.4x) |
| `words` | 0.143 | 0.393 (2.8x) | 8.040 (56.4x) | 0.651 (4.6x) |
| `lox` | 0.116 | 0.896 (7.7x) | 18.464 (158.9x) | 3.577 (30.8x) |

Peak memory in MiB:

| Program | C (gcc -O2) | Tarn, native | Tarn, interpreter | Python |
|---|---:|---:|---:|---:|
| `fib` | 1.8 | 0.2 | 8.4 | 9.5 |
| `sieve` | 11.4 | 76.1 | 237.2 | 86.0 |
| `nbody` | 1.9 | 0.2 | 8.1 | 10.0 |
| `trees` | 9.9 | 12.0 | 38.1 | 17.7 |
| `words` | 22.8 | 45.7 | 58.6 | 58.3 |
| `lox` | 14.1 | 18.6 | 58.1 | 39.3 |

## Before and after

Three changes to native code were made since the first version of this report, and
this section says what each did to these programs:

1. **Small values are not objects** (D81 to D86, `docs/VALUES.md`): a tuple, an
   `Option`, a `Result` and every other small enum that does not contain itself is up
   to four words in registers, fields and list elements instead of an allocation.
2. **`List.filled` allocates once** (D87) instead of pushing its elements one by one.
3. **Reads without a count** (D88): `xs[i]` and `p.name` no longer take a reference and
   give it back where the code shows that nothing can take the value away meanwhile.

"Before" is the compiler of commit `2ac8953`, "after" the one of this commit, both
built with `cargo build --release` and timed on the same sources in the same hour.
The two were run in turn, one run of each after the other, so that both see the same
machine: 50 runs each of the compiled programs, 9 runs each in the interpreter. The
fastest run counts. (`python3 bench/run.py --tarn OLD/target/release/tarn` gives the
tables above for another build of the compiler; the taking of turns is not in the
script.)

Compiled programs, seconds and peak MiB:

| Program | Before | After | Change | Memory before | Memory after |
|---|---:|---:|---:|---:|---:|
| `fib` | 0.071 | 0.071 | none | 0.2 | 0.2 |
| `sieve` | 0.283 | 0.177 | 37% faster | 127.9 | 76.1 |
| `nbody` | 0.139 | 0.123 | 12% faster | 0.2 | 0.2 |
| `trees` | 0.402 | 0.413 | **3% slower** | 12.0 | 12.0 |
| `words` | 0.407 | 0.386 | 5% faster | 45.9 | 45.7 |
| `lox` | 1.215 | 0.895 | 26% faster | 19.9 | 18.6 |

The interpreter, seconds:

| Program | Before | After | Change |
|---|---:|---:|---:|
| `fib` | 4.608 | 5.180 | **12% slower** |
| `sieve` | 5.767 | 5.295 | 8% faster |
| `nbody` | 8.318 | 7.803 | 6% faster |
| `trees` | 9.438 | 9.495 | 1% slower |
| `words` | 8.000 | 8.037 | the same |
| `lox` | 18.310 | 18.517 | 1% slower |

Which change did what:

- **`sieve`** is `List.filled` alone: one allocation of 76 MiB instead of a list that
  doubled its way to 128. The interpreter gains the same way (its `filled` was a loop
  of `push` in Tarn too).
- **`lox`** is mostly the small values. The Tarn program makes 3.4 million objects on
  this script where it made 23.2 million: every evaluated expression was a `Result`
  holding a `Value`, two allocations, and is now three words. That took it from 1.22 s
  to 0.98 s (`docs/VALUES.md` 8.1); the reads without a count take it to 0.90 s.
- **`nbody`** is the reads: `let a = bodies[i]` and `let b = bodies[j]` in the two
  inner loops borrow their bodies from the list now.
- **`words`** is the reads too: the small values left it where it was (0.423 and
  0.422 s in `docs/VALUES.md` 8.1).
- **`fib`** has no tuple, list or object in it.
- In the interpreter only `sieve` has a reason in the code, `List.filled`. `nbody`
  is 6% faster there without one, as `fib` is slower without one (below).

### What got slower

**`trees`, compiled, 3 to 5%.** In four rounds of 25 runs, in turn with the old
executable: 0.401 to 0.406 s before, 0.413 to 0.425 s after. `build` and
`count` are the same machine code as before. What changed is the runtime function
that frees an object and lets go of what it held: it now also knows objects whose
fields are several words wide and takes its bits from a mask, and it is twice as long
(2,158 bytes for 1,100). `trees` frees 22 million objects and does nothing else with
the runtime, so this is where the time must be; no profiler is installed on this
machine to say which instructions.

Two more things are known about it. First, the time of this program depends on where
its code lies in memory, by more than these 3%: while the small values were built its
time went 0.419, 0.405, 0.390, 0.392, 0.438 s over five steps, the last two of which
have the same machine code in everything `trees` runs and differ only in the addresses
(`docs/VALUES.md` 8.2). Second, a runtime built with every function starting at a
multiple of 64 bytes (`-C llvm-args=-align-all-functions=6`) runs `trees` in 0.400 and
0.408 s in two rounds of 25 runs where the ordinary build of the same day took 0.419
to 0.425 s, and moves none of the other programs by more than 2%, either way. That is
not
switched on (D91): it passes an option of LLVM through rustc, which no version of
either promises to keep, for one program of 39 lines. A code check added to the same
function during this work cost `trees` another 5% and was moved out of it (D89); that
one is not in the numbers above.

**`fib` in the interpreter, 12%.** The interpreter's code for calls and arithmetic did
not change. The step that brought the slowdown (commit `9147fa8`: 4.63 s before it,
5.17 s after) changed one function of the interpreter, `same`, which `fib` never
calls. Keeping that function out of line changes nothing, nor does keeping its caller
out of line. Built as a single unit of code (`codegen-units = 1`) the old interpreter
takes 6.42 s and the new one 6.25 s: both slower, and the new one no slower than the
old. So it is the way rustc divides the interpreter among units and what it then
inlines across them, which a change anywhere in the file can shift. Three attempts did
not get the 12% back and it is left as it is (`PROGRESS.md`); the interpreter is the
reference for what programs mean, and the other five programs did not get slower in
it beyond 1%, which is what two runs of the same executable differ by.

Nothing else got slower. Peak memory of the interpreter is 0.6 to 1.0 MiB higher
than before in every program; two builds of the same source differ by as much (7.2 to
7.4 MiB and 8.0 MiB for a program that prints one line), so that is not a change of the
interpreter.

## What the numbers say

**Compiled Tarn is 3 to 8 times slower than C on five of the six programs, and a
little faster on the sixth.** It is 1.7 to 37 times faster than Python. **The
interpreter is 1.6 to 12 times slower than Python.** Compiled Tarn needs less memory
than Python everywhere, and more than C everywhere except where C's library has a floor
of its own (a static Tarn program that allocates nothing has 0.2 MiB in use).

Why, program by program. The side measurements were taken the same way (fastest of 5)
on the same machine; they are not in the script.

- **`fib` (4.1x).** Every call in Tarn compares the stack pointer with the stack limit,
  and every `+` and `-` checks for overflow. That is part of it. The other part is that
  GCC at `-O2` rewrites the function: it turns one of the two recursive calls into a loop
  and inlines several levels of the other. The same C file takes 0.067 s with `gcc -O1`
  and 0.034 s with `clang -O2`; Tarn's native backend, Cranelift, does none of this.
- **`sieve` (3.8x).** A `Bool` in a Tarn list takes 8 bytes where C uses one, so the
  program walks 76 MiB instead of 10: the C program with `long` flags takes 0.169 s
  instead of 0.048 s, close to the 0.180 s of Tarn. What is left on top is that every
  index is checked against the length and every addition against overflow.
- **`nbody` (3.4x).** A Tarn list of structs is a list of pointers to separately
  allocated objects. `bodies[i]` is a bounds check and a load, and every field access
  goes through the pointer; C has the five bodies side by side in one array and keeps
  the fields in registers. No profiler is installed on this machine, so how the time
  divides among these is not measured.
- **`trees` (0.9x).** The one case where Tarn wins, and it is the allocator, not the
  compiler: Tarn's `alloc` and `free` pop and push a list of blocks of one size, which is
  less work than glibc's `malloc` does. Dropping a tree is reference counting in Tarn and
  a walk that calls `free` in C. A `Tree` is an enum that contains itself, so its nodes
  are objects as before.
- **`words` (2.8x).** The C program never copies a word: its table points into the file's
  text, and it has its own hash table of 40 lines. The Tarn program is 30 lines, and
  `lines` and `split` (written in Tarn) make a string for every line and every word.
  Python is only 1.7 times slower than Tarn here because its `split` and `dict` are
  C code.
- **`lox` (7.7x).** The largest distance, in the program that looks most like what
  people write. The three versions walk the same tree with the same environments and
  tables. What is known to differ: the Tarn evaluator hands a `Result` up through
  every call and tests it, where the C version leaves with `exit` at a runtime error;
  the keys of the C version's tables point into the text of the script, where Tarn's
  `Map` holds strings of its own; assigning to a global is one lookup in C and two in
  Tarn (`has`, then the store). The Tarn version allocates 3.4 million objects for
  this script and the C version 1,654,730 blocks (counted by linking it with
  `--wrap=malloc` and `--wrap=realloc`): in C the list of an environment's values and
  the tables of an instance and of a class are fields of their owner, and only their
  slots are a block of their own, where Tarn's `Env`, `Instance` and `Class` point to
  a `List` or a `Map` that is one more object; and a call without arguments allocates
  no array in C. GCC turns three calls of the evaluator into jumps, which Tarn's
  backend never does: the `return eval(...)` for what stands in parentheses and for
  the right side of `and` and `or`, and the branch of an `if`. The C version never
  frees the syntax tree, the tokens or the text of the script, which the Tarn version
  gives back before it ends; the Python version has no code for memory at all (CPython
  counts the references and collects the rings). In the parser only, the C version
  has one function for the six levels of binary operators and finds a keyword by
  comparing with all sixteen, where Tarn has a function for each level and a `Map`.
  How the 0.78 s divide among these was not measured. Python is 4 times slower than
  Tarn and 31 times slower than C.

**The interpreter** walks the typed syntax tree, values are boxed, and the standard
library is Tarn source that is interpreted like the program itself, so in `words` even
splitting a line is done byte by byte by the interpreter, and in `lox` an interpreter
runs an interpreter. It is the reference for what programs mean and was written to be
read, not to be fast: `tarn run` is for trying things out and for tests, `tarn build`
(or `tarn run --native`) for anything that takes time.

## How to read this

- One machine, one run of the script, fastest of five runs each. The differences
  discussed under "What the numbers say" are far larger than the noise between runs (a
  few percent, except for the runs under 100 ms: `fib` in Tarn takes 0.071 s in its
  best runs and 0.078 to 0.097 s in most, with the same executable, which is why the
  two tables above show different numbers for it). The differences under "Before and
  after" are not all larger than the noise, which is why those were measured in turn
  and more often.
- What is timed is the whole process. For Python that includes 20 ms of starting the
  interpreter, for `tarn run` 12 ms of parsing and checking the program and the standard
  library.
- C was compiled with `gcc -O2`, not `-O3` and not for this machine's processor. Python
  is CPython without a JIT. Tarn has no optimisation settings.
- The three versions of a program do the same work in the same way, in the way each
  language makes natural: the C `sieve` uses bytes, the Python `words` uses `dict`, the
  Python `lox` finds the code for a node in a table by its class. They are not tuned.
  An experienced Python programmer would write `sieve` with slices and be several times
  faster; a C programmer could make `trees` faster with an arena, and `lox` much faster
  as a bytecode machine.
- Six programs say something about calls, loops, floating point, allocation, strings
  and one program of some size. They say nothing about I/O-heavy tools or about compile
  time.
