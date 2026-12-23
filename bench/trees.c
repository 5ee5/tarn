/* Allocation: complete binary trees are built, counted and dropped, about
   22 million nodes in all, while one large tree stays alive. */
#include <stdio.h>
#include <stdlib.h>

struct node {
    struct node *left, *right;
};

static struct node *build(int depth)
{
    struct node *n = malloc(sizeof *n);
    if (!n)
        exit(1);
    if (depth == 0) {
        n->left = n->right = NULL;
    } else {
        n->left = build(depth - 1);
        n->right = build(depth - 1);
    }
    return n;
}

static long count(const struct node *n)
{
    if (!n)
        return 0;
    return 1 + count(n->left) + count(n->right);
}

static void drop(struct node *n)
{
    if (!n)
        return;
    drop(n->left);
    drop(n->right);
    free(n);
}

int main(void)
{
    int deepest = 16;
    struct node *one = build(deepest + 1);
    printf("one tree of depth %d: %ld nodes\n", deepest + 1, count(one));
    drop(one);
    struct node *kept = build(deepest);
    for (int depth = 4; depth <= deepest; depth += 2) {
        long trees = 1L << (deepest - depth + 4);
        long nodes = 0;
        for (long i = 0; i < trees; i++) {
            struct node *t = build(depth);
            nodes += count(t);
            drop(t);
        }
        printf("%ld trees of depth %d: %ld nodes\n", trees, depth, nodes);
    }
    printf("the tree that was kept, depth %d: %ld nodes\n", deepest, count(kept));
    drop(kept);
    return 0;
}
