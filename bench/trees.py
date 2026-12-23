# Allocation: complete binary trees are built, counted and dropped, about
# 22 million nodes in all, while one large tree stays alive.


def build(depth):
    if depth == 0:
        return (None, None)
    return (build(depth - 1), build(depth - 1))


def count(tree):
    if tree is None:
        return 0
    return 1 + count(tree[0]) + count(tree[1])


def main():
    deepest = 16
    print(f"one tree of depth {deepest + 1}: {count(build(deepest + 1))} nodes")
    kept = build(deepest)
    for depth in range(4, deepest + 1, 2):
        trees = 1 << (deepest - depth + 4)
        nodes = 0
        for _ in range(trees):
            nodes += count(build(depth))
        print(f"{trees} trees of depth {depth}: {nodes} nodes")
    print(f"the tree that was kept, depth {deepest}: {count(kept)} nodes")


main()
