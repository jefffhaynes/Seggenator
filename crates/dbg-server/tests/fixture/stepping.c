/*
 * Test firmware for source stepping, breakpoints in files that share a name, and enum
 * values. It is built for ARMv6-M, which the simulator runs. The tests find lines by the
 * markers in the trailing comments.
 */
#include <stdint.h>

/* Enumerators that need the top bit of a 1-byte or 2-byte constant. */
typedef enum { NMI_IRQn = -14, WWDG_IRQn = 0, CRS_IRQn = 144 } IRQn_Type;
typedef enum { OK = 0, BUSY = 200, FAILED = 1000 } status_t;
typedef enum { BLOCK_SMALL = 1, BLOCK_LARGE = 40000, BLOCK_HUGE = 100000 } block_t;

volatile IRQn_Type g_irq = CRS_IRQn;
volatile status_t g_status = BUSY;
volatile block_t g_block = BLOCK_LARGE;

typedef struct {
    volatile uint32_t SR;
    volatile uint32_t DR;
} uart_t;
#define UART ((uart_t *)0x40011000)
uart_t *const g_uart = UART;

volatile uint32_t g_a, g_b;

uint32_t motor_update(uint32_t x);
uint32_t heater_update(uint32_t x);

__attribute__((noinline)) uint32_t leaf(uint32_t x)
{
    uint32_t y = x * 3;                 /* leaf: first line */
    g_b = y;
    return y + 1;
}

__attribute__((noinline)) void leaf_void(uint32_t x)
{
    g_b = x;                            /* leaf_void: first line */
}

__attribute__((noinline)) uint32_t recurse(uint32_t n)
{
    if (n == 0) {                       /* recurse: first line */
        return 1;
    }
    n = n + recurse(n - 1);             /* recurse: call */
    g_b = n;                            /* recurse: after the call */
    return n;
}

__attribute__((noinline)) uint32_t tail_target(uint32_t x)
{
    g_b = x;                            /* tail_target: first line */
    return x + 1;
}

/* GCC makes no tail calls on ARMv6-M, so this one is written out. */
__attribute__((naked, noinline)) uint32_t tail_caller(uint32_t x)
{
    __asm volatile("add r0, #1\n\tb tail_target"); /* tail_caller: tail call */
}

__attribute__((noinline)) uint32_t choose(uint32_t x)
{
    switch (x) {                        /* choose: switch */
    case 0: g_b = 10; break;
    case 1: g_b = 21; break;
    case 2: g_b = 32; break;            /* choose: case 2 */
    case 3: g_b = 43; break;
    case 4: g_b = 54; break;
    case 5: g_b = 65; break;
    default: g_b = 0; break;
    }
    return g_b;                         /* choose: after the switch */
}

int main(void)
{
    g_a = 1;                            /* main: first line */
    g_a = leaf(g_a);                    /* main: leaf call */
    leaf_void(5);                       /* main: leaf_void call */
    g_a = recurse(3);                   /* main: recurse call */
    g_a = tail_caller(6);               /* main: tail_caller call */
    g_a = choose(2);                    /* main: choose call */
    g_a = motor_update(7);              /* main: motor call */
    g_a = heater_update(8);             /* main: heater call */
    for (;;) {
        g_a++;                          /* main: loop */
    }
}

extern uint32_t _sidata, _sdata, _edata, _sbss, _ebss, _estack;

void Reset_Handler(void)
{
    uint32_t *from = &_sidata;
    for (uint32_t *to = &_sdata; to < &_edata;) {
        *to++ = *from++;
    }
    for (uint32_t *to = &_sbss; to < &_ebss;) {
        *to++ = 0;
    }
    main();
}

__attribute__((section(".isr_vector"), used)) void (*const vectors[16])(void) = {
    (void (*)(void))&_estack,
    Reset_Handler,
};
