#!/usr/bin/env python3
"""Times the six programs of this directory in Tarn, C and Python.

    python3 bench/run.py [--runs N] [--only NAME] [--markdown FILE] [--tarn TARN]

Each program exists three times (NAME.tarn, NAME.c, NAME.py), doing the same
work the same way and printing the same text. The sixth, `lox`, is an
interpreter for the language Lox running the script `lox.lox`; its Tarn
version is the application in `apps/lox`. This script builds the Tarn and C
versions, runs every version several times, checks that all of them print
exactly the same, and reports the fastest run of each and the memory it
needed at its peak (which needs /usr/bin/time). Run it from the project
root, on a quiet machine.

`--tarn TARN` times another build of the compiler, an older one for
instance, on the same sources: nothing is built with cargo then. TARN is a
path, or a name without a slash that is looked for on PATH as a shell does.

What is timed is the whole process, from start to exit, so the start of the
Python interpreter (about 20 ms) is part of its numbers.
"""

import argparse
import os
import platform
import shutil
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
BUILD = os.path.join(ROOT, "target", "bench")
TARN = os.path.join(ROOT, "target", "release", "tarn")

# The programs, and what each is given as arguments.
PROGRAMS = ["fib", "sieve", "nbody", "trees", "words", "lox"]
WORDS_FILE = os.path.join(BUILD, "words.txt")
ARGUMENTS = {"words": [WORDS_FILE], "lox": [os.path.join(HERE, "lox.lox")]}
# Where the Tarn version is, if not next to the others.
TARN_SOURCES = {"lox": os.path.join(ROOT, "apps", "lox", "lox.tarn")}
ABOUT = {
    "fib": "calls: `fib(35)`, 30 million of them",
    "sieve": "a loop over a list: the primes below 10 million",
    "nbody": "floating point and fields: five bodies, 500,000 steps",
    "trees": "allocation: 22 million tree nodes built and dropped",
    "words": "strings and a map: the words of a 19 MB file counted",
    "lox": "a larger program: a tree-walking interpreter running a script",
}


def write_words(path):
    """Two million words from 30,000 different ones, a few of them common."""
    syllables = ["ka", "to", "mi", "ne", "ru", "so", "la", "vi", "en", "or", "ta", "ul"]
    state = 12345

    def rand():
        nonlocal state
        state = (state * 6364136223846793005 + 1442695040888963407) % (1 << 64)
        return state >> 33

    vocabulary = []
    seen = set()
    while len(vocabulary) < 30000:
        word = "".join(syllables[rand() % len(syllables)] for _ in range(2 + rand() % 4))
        if word not in seen:
            seen.add(word)
            vocabulary.append(word)
    lines = []
    line = []
    for _ in range(2000000):
        # The product of two uniform numbers favours the start of the list.
        index = (rand() % 30000) * (rand() % 30000) // 30000
        line.append(vocabulary[index])
        if len(line) == 12:
            lines.append(" ".join(line))
            line = []
    with open(path, "w") as f:
        f.write("\n".join(lines) + "\n")


def run(command):
    """Runs a command; returns (seconds, output)."""
    started = time.perf_counter()
    result = subprocess.run(command, capture_output=True)
    seconds = time.perf_counter() - started
    if result.returncode != 0:
        sys.exit(f"{' '.join(command)} failed ({result.returncode}):\n{result.stderr.decode()}")
    return seconds, result.stdout


def peak_memory(command):
    """The most memory a run of the command had in use, in KiB, or None.

    Measured by /usr/bin/time in a run of its own. (The resource usage that
    Python reports for a child counts the memory of this script from before
    the child became another program, so it cannot be used.)
    """
    report = os.path.join(BUILD, "memory.txt")
    try:
        subprocess.run(["/usr/bin/time", "-f", "%M", "-o", report] + command, capture_output=True, check=True)
        with open(report) as f:
            return int(f.read().split()[-1])
    except (OSError, ValueError, IndexError, subprocess.CalledProcessError):
        return None


def mib(kib):
    return "?" if kib is None else f"{kib / 1024:.1f}"


def check(command):
    result = subprocess.run(command, capture_output=True, text=True)
    if result.returncode != 0:
        sys.exit(f"{' '.join(command)} failed:\n{result.stdout}{result.stderr}")
    return result.stdout


def version(command):
    return check(command).splitlines()[0].strip()


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--only", action="append", choices=PROGRAMS)
    parser.add_argument("--markdown", help="also write the tables to this file")
    parser.add_argument("--tarn", help="the compiler to time instead of target/release/tarn")
    options = parser.parse_args()
    programs = options.only or PROGRAMS

    os.makedirs(BUILD, exist_ok=True)
    tarn = TARN
    if options.tarn:
        # A name without a slash is looked up on PATH, anything else is a path.
        found = shutil.which(options.tarn)
        if found is None:
            print(f"run.py: --tarn {options.tarn}: no such program", file=sys.stderr)
            sys.exit(2)
        tarn = os.path.abspath(found)
    else:
        check(["cargo", "build", "--release", "--quiet", "--manifest-path", os.path.join(ROOT, "Cargo.toml")])
    if not os.path.exists(WORDS_FILE):
        write_words(WORDS_FILE)

    # (label, how the program is run)
    variants = {}
    for name in programs:
        source = os.path.join(HERE, name)
        c_exe = os.path.join(BUILD, name + "-c")
        tarn_exe = os.path.join(BUILD, name + "-tarn")
        check(["gcc", "-O2", "-o", c_exe, source + ".c", "-lm"])
        tarn_source = TARN_SOURCES.get(name, source + ".tarn")
        check([tarn, "build", tarn_source, "-o", tarn_exe])
        extra = ARGUMENTS.get(name, [])
        variants[name] = [
            ("C (gcc -O2)", [c_exe] + extra),
            ("Tarn, native", [tarn_exe] + extra),
            ("Tarn, interpreter", [tarn, "run", tarn_source] + extra),
            ("Python", [sys.executable, source + ".py"] + extra),
        ]

    lines = []

    def say(text=""):
        print(text, flush=True)
        lines.append(text)

    cpu = "unknown processor"
    with open("/proc/cpuinfo") as f:
        for line in f:
            if line.startswith("model name"):
                cpu = line.split(":", 1)[1].strip()
                break
    say(f"Machine: {cpu}, {platform.system()} {platform.release()}.")
    which = f"the tarn of `--tarn {options.tarn}`" if options.tarn else "tarn built with `cargo build --release`"
    say(f"Compilers: {version(['gcc', '--version'])}; Python {platform.python_version()}; {which}.")
    say(f"Each number is the fastest of {options.runs} runs of the whole process.")
    say()

    table = {}
    for name in programs:
        expected = None
        for label, command in variants[name]:
            best = None
            for _ in range(options.runs):
                seconds, out = run(command)
                if expected is None:
                    expected = out
                elif out != expected:
                    sys.exit(f"{name}: {label} prints something else than C:\n{out.decode()}\n---\n{expected.decode()}")
                best = seconds if best is None else min(best, seconds)
            memory = peak_memory(command)
            table[(name, label)] = (best, memory)
            print(f"  {name:6} {label:18} {best:8.3f} s  {mib(memory):>7} MiB", file=sys.stderr, flush=True)

    labels = [label for label, _ in variants[programs[0]]]
    say("Time in seconds, and how many times the time of C:")
    say()
    say("| Program | " + " | ".join(labels) + " |")
    say("|---|" + "---:|" * len(labels))
    for name in programs:
        base = table[(name, labels[0])][0]
        cells = []
        for label in labels:
            seconds = table[(name, label)][0]
            cells.append(f"{seconds:.3f}" if label == labels[0] else f"{seconds:.3f} ({seconds / base:.1f}x)")
        say(f"| `{name}` | " + " | ".join(cells) + " |")
    say()
    say("Peak memory in MiB:")
    say()
    say("| Program | " + " | ".join(labels) + " |")
    say("|---|" + "---:|" * len(labels))
    for name in programs:
        say(f"| `{name}` | " + " | ".join(mib(table[(name, label)][1]) for label in labels) + " |")
    say()
    for name in programs:
        say(f"- `{name}`: {ABOUT[name]}")

    if options.markdown:
        with open(options.markdown, "w") as f:
            f.write("\n".join(lines) + "\n")


if __name__ == "__main__":
    main()
