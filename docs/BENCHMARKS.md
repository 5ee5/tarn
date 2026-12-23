# Benchmarks

Five programs, each written three times: in Tarn, in C and in Python. The sources are in
`bench/`, and `python3 bench/run.py` builds them, runs them, checks that all versions of
a program print exactly the same, and prints the tables below.

| Program | What it stresses |
|---|---|
| `fib` | calls: `fib(35)` the slow way, 30 million calls |
| `sieve` | a loop over a list: the primes below 10 million |
| `nbody` | floating point and fields: five bodies, 500,000 steps |
| `trees` | allocation: 22 million tree nodes built and dropped while one large tree stays alive |
| `words` | strings and a map: the words of a 12 MB file counted and sorted |

## Results

Machine: Intel(R) Xeon(R) CPU E5-2680 v4 @ 2.40GHz, Linux 7.3.10-gentoo.
Compilers: gcc (Gentoo 16.2.1_p20260926 p1) 16.2.1 20260926; Python 3.14.10; tarn built with `cargo build --release`.
Each number is the fastest of 5 runs of the whole process.

Time in seconds, and how many times the time of C:

| Program | C (gcc -O2) | Tarn, native | Tarn, interpreter | Python |
|---|---:|---:|---:|---:|
| `fib` | 0.019 | 0.078 (4.1x) | 5.849 (309.0x) | 1.720 (90.9x) |
| `sieve` | 0.051 | 0.299 (5.8x) | 6.199 (120.4x) | 1.789 (34.7x) |
| `nbody` | 0.038 | 0.147 (3.9x) | 9.629 (253.0x) | 4.771 (125.4x) |
| `trees` | 0.474 | 0.398 (0.8x) | 9.964 (21.0x) | 3.007 (6.3x) |
| `words` | 0.138 | 0.406 (2.9x) | 8.721 (63.1x) | 0.664 (4.8x) |

Peak memory in MiB:

| Program | C (gcc -O2) | Tarn, native | Tarn, interpreter | Python |
|---|---:|---:|---:|---:|
| `fib` | 1.8 | 0.2 | 7.9 | 9.6 |
| `sieve` | 11.4 | 127.9 | 236.6 | 85.9 |
| `nbody` | 1.9 | 0.2 | 8.2 | 10.0 |
| `trees` | 10.0 | 12.0 | 37.6 | 17.7 |
| `words` | 22.8 | 45.9 | 57.9 | 58.4 |

## What the numbers say

**Compiled Tarn is 3 to 6 times slower than C on four of the five programs, and a little
faster on the fifth.** It is 1.6 to 32 times faster than Python. **The interpreter is 2
to 13 times slower than Python.** Compiled Tarn needs less memory than Python everywhere
except in `sieve`, and more than C everywhere except where C's library has a floor of
its own (a static Tarn program that allocates nothing has 0.2 MiB in use).

Why, program by program. The side measurements were taken the same way (fastest of 5)
on the same machine; they are not in the script.

- **`fib` (4.1x).** Every call in Tarn compares the stack pointer with the stack limit,
  and every `+` and `-` checks for overflow. That is part of it. The other part is that
  GCC at `-O2` rewrites the function: it turns one of the two recursive calls into a loop
  and inlines several levels of the other. The same C file takes 0.067 s with `gcc -O1`
  and 0.034 s with `clang -O2`; Tarn's native backend, Cranelift, does none of this.
- **`sieve` (5.8x).** Three things. A `Bool` in a Tarn list takes 8 bytes where C uses
  one, so the program walks 76 MiB instead of 10: the C program with `long` flags takes
  0.169 s instead of 0.051 s. `List.filled` is written in Tarn and pushes the elements
  one by one into a list that grows by doubling: filling the list and reading it once
  takes 0.16 s of the 0.30 s, and the doubling is why the peak is 128 MiB and not 76.
  And every index is checked against the length and every addition against overflow.
- **`nbody` (3.9x).** A Tarn list of structs is a list of pointers to separately
  allocated objects. `bodies[i]` is a bounds check, a load and a reference count going
  up and down again, and every field access goes through the pointer; C has the five
  bodies side by side in one array and keeps the fields in registers. No profiler is
  installed on this machine, so how the time divides among these is not measured.
- **`trees` (0.8x).** The one case where Tarn wins, and it is the allocator, not the
  compiler: Tarn's `alloc` and `free` pop and push a list of blocks of one size, which is
  less work than glibc's `malloc` does. Dropping a tree is reference counting in Tarn and
  a walk that calls `free` in C.
- **`words` (2.9x).** The C program never copies a word: its table points into the file's
  text, and it has its own hash table of 40 lines. The Tarn program is 30 lines, and
  `lines` and `split` (written in Tarn) make a string for every line and every word.
  Python is only 1.6 times slower than Tarn here because its `split` and `dict` are
  C code.

**The interpreter** walks the typed syntax tree, values are boxed, and the standard
library is Tarn source that is interpreted like the program itself, so in `words` even
splitting a line is done byte by byte by the interpreter. It is the reference for what
programs mean and was written to be read, not to be fast: `tarn run` is for trying
things out and for tests, `tarn build` (or `tarn run --native`) for anything that takes
time.

## How to read this

- One machine, one run of the script, fastest of five runs each. The differences
  discussed above are far larger than the noise between runs (a few percent, except
  for the runs under 100 ms, where it is up to a quarter: `fib` in Tarn measured between
  0.078 s and 0.097 s on different occasions).
- What is timed is the whole process. For Python that includes 20 ms of starting the
  interpreter, for `tarn run` 12 ms of parsing and checking the program and the standard
  library.
- C was compiled with `gcc -O2`, not `-O3` and not for this machine's processor. Python
  is CPython without a JIT. Tarn has no optimisation settings.
- The three versions of a program do the same work in the same way, in the way each
  language makes natural: the C `sieve` uses bytes, the Python `words` uses `dict`. They
  are not tuned. An experienced Python programmer would write `sieve` with slices and be
  several times faster; a C programmer could make `trees` faster with an arena.
- Five small programs say something about calls, loops, floating point, allocation and
  strings. They say nothing about large programs, about I/O-heavy tools, or about
  compile time.
