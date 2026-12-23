/* Loops over an array: the primes below ten million, by the sieve of
   Eratosthenes. */
#include <stdio.h>
#include <stdlib.h>

int main(void)
{
    long limit = 10000000;
    unsigned char *composite = calloc(limit, 1);
    long count = 0, last = 0;
    if (!composite)
        return 1;
    for (long n = 2; n < limit; n++) {
        if (!composite[n]) {
            count++;
            last = n;
            for (long multiple = n * n; multiple < limit; multiple += n)
                composite[multiple] = 1;
        }
    }
    printf("%ld primes, the largest is %ld\n", count, last);
    free(composite);
    return 0;
}
