#!/bin/sh
# Rebuilds stepping-O0.elf and stepping-Os.elf with GCC for Arm. Run from this directory.
# The ELF files are checked in, so the tests do not need the compiler.
set -eu
for level in O0 Os; do
    arm-none-eabi-gcc -mcpu=cortex-m0 -mthumb "-$level" -g -gdwarf-5 -ffreestanding \
        -fno-builtin -fno-toplevel-reorder -fdebug-prefix-map="$(pwd)"=/firmware \
        -nostdlib -Wl,-T,link.ld -Wl,--build-id=none -Wl,-n \
        -o "stepping-$level.elf" stepping.c motor/pid.c heater/pid.c switch.S
done
