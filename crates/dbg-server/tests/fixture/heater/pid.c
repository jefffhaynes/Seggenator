/* The other file called pid.c, with code on the same lines. */
#include <stdint.h>

extern volatile uint32_t g_b;

__attribute__((noinline)) uint32_t heater_update(uint32_t x)
{
    g_b = x;
    return x + 200;
}
