/* Entry point and reset handler of the dseg-sym test firmware built for RISC-V. */
#include <stdint.h>

extern uint32_t _estack, _sidata, _sdata, _edata, _sbss, _ebss;
int main(void);

void Reset_Handler(void)
{
    uint32_t *src = &_sidata;
    for (uint32_t *dst = &_sdata; dst < &_edata;) {
        *dst++ = *src++;
    }
    for (uint32_t *dst = &_sbss; dst < &_ebss;) {
        *dst++ = 0;
    }
    main();
    for (;;) {
    }
}

/* Sets the stack pointer, turns the FPU on (mstatus.FS = Initial) and calls
 * Reset_Handler with a zero return address, which ends a call stack. */
__attribute__((naked, section(".text.start"))) void _start(void)
{
    __asm__ volatile(
        "la sp, _estack\n"
        "li t0, 0x2000\n"
        "csrs mstatus, t0\n"
        "li ra, 0\n"
        "j Reset_Handler\n");
}
