# Strings and a map: how often each word occurs in a file of two million
# words, the ten most frequent first.
import sys


def main():
    if len(sys.argv) < 2:
        sys.exit("usage: words FILE")
    with open(sys.argv[1], "rb") as f:
        text = f.read().decode("ascii")
    counts = {}
    total = 0
    for line in text.split("\n"):
        for word in line.split(" "):
            if word:
                counts[word] = counts.get(word, 0) + 1
                total += 1
    entries = sorted(counts.items(), key=lambda e: (-e[1], e[0]))
    print(f"{total} words, {len(entries)} different")
    for word, count in entries[:10]:
        print(f"{count} {word}")


main()
