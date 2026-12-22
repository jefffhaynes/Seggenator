/* A second file of the dseg-sym test firmware, with its own static named counter. */
#include "motor.h"

static uint32_t counter = 7;

__attribute__((noinline)) int32_t ratio(int32_t a, int32_t b)
{
    int32_t q = a / b;
    return q;
}

uint32_t util_count(void)
{
    return ++counter;
}
