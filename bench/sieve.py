# Loops over a list: the primes below ten million, by the sieve of
# Eratosthenes.


def main():
    limit = 10000000
    composite = [False] * limit
    count = 0
    last = 0
    for n in range(2, limit):
        if not composite[n]:
            count += 1
            last = n
            multiple = n * n
            while multiple < limit:
                composite[multiple] = True
                multiple += n
    print(f"{count} primes, the largest is {last}")


main()
