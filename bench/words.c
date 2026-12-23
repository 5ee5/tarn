/* Strings and a map: how often each word occurs in a file of two million
   words, the ten most frequent first. */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

struct entry {
    const char *word; /* not terminated; NULL in an empty slot */
    size_t len;
    long count;
};

static struct entry *table;
static size_t slots, used;

static uint64_t hash(const char *s, size_t len)
{
    uint64_t h = 1469598103934665603u;
    for (size_t i = 0; i < len; i++)
        h = (h ^ (unsigned char)s[i]) * 1099511628211u;
    return h;
}

static struct entry *find(struct entry *t, size_t n, const char *word, size_t len)
{
    size_t i = hash(word, len) & (n - 1);
    while (t[i].word && (t[i].len != len || memcmp(t[i].word, word, len) != 0))
        i = (i + 1) & (n - 1);
    return &t[i];
}

static void grow(void)
{
    size_t n = slots ? slots * 2 : 1024;
    struct entry *bigger = calloc(n, sizeof *bigger);
    if (!bigger)
        exit(1);
    for (size_t i = 0; i < slots; i++)
        if (table[i].word)
            *find(bigger, n, table[i].word, table[i].len) = table[i];
    free(table);
    table = bigger;
    slots = n;
}

static void add(const char *word, size_t len)
{
    if (used * 2 >= slots)
        grow();
    struct entry *e = find(table, slots, word, len);
    if (!e->word) {
        e->word = word;
        e->len = len;
        used++;
    }
    e->count++;
}

static int order(const void *pa, const void *pb)
{
    const struct entry *a = pa, *b = pb;
    if (a->count != b->count)
        return a->count > b->count ? -1 : 1;
    size_t shorter = a->len < b->len ? a->len : b->len;
    int c = memcmp(a->word, b->word, shorter);
    if (c != 0)
        return c;
    return a->len < b->len ? -1 : a->len > b->len;
}

int main(int argc, char **argv)
{
    if (argc < 2) {
        fprintf(stderr, "usage: words FILE\n");
        return 1;
    }
    FILE *f = fopen(argv[1], "rb");
    if (!f) {
        perror(argv[1]);
        return 1;
    }
    fseek(f, 0, SEEK_END);
    long size = ftell(f);
    rewind(f);
    char *text = malloc(size + 1);
    if (!text || fread(text, 1, size, f) != (size_t)size)
        return 1;
    fclose(f);

    long total = 0;
    long at = 0;
    while (at < size) {
        while (at < size && (text[at] == ' ' || text[at] == '\n'))
            at++;
        long start = at;
        while (at < size && text[at] != ' ' && text[at] != '\n')
            at++;
        if (at > start) {
            add(text + start, at - start);
            total++;
        }
    }

    struct entry *entries = malloc((used ? used : 1) * sizeof *entries);
    size_t n = 0;
    for (size_t i = 0; i < slots; i++)
        if (table[i].word)
            entries[n++] = table[i];
    qsort(entries, n, sizeof *entries, order);
    printf("%ld words, %zu different\n", total, n);
    for (size_t i = 0; i < n && i < 10; i++)
        printf("%ld %.*s\n", entries[i].count, (int)entries[i].len, entries[i].word);
    free(entries);
    free(table);
    free(text);
    return 0;
}
