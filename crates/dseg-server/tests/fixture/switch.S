/*
 * What GCC calls for a dense switch on ARMv6-M when optimizing for size: r0 is the case,
 * and a table of half-word offsets in bytes follows the call, so that the call returns
 * past its own return address.
 */
    .syntax unified
    .cpu cortex-m0
    .thumb
    .text
    .global __gnu_thumb1_case_uqi
    .type __gnu_thumb1_case_uqi, %function
    .thumb_func
__gnu_thumb1_case_uqi:
    push {r1}
    mov r1, lr
    lsrs r1, r1, #1
    lsls r1, r1, #1
    ldrb r1, [r1, r0]
    lsls r1, r1, #1
    add lr, lr, r1
    pop {r1}
    bx lr
    .size __gnu_thumb1_case_uqi, . - __gnu_thumb1_case_uqi
