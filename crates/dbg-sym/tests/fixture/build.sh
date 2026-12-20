#!/bin/sh
# Rebuilds the dbg-sym test fixtures with clang and ld.lld: firmware.elf, linked for the
# engine's generic simulator (flash at 0), and firmware-stm32f4.elf, the same code linked
# for an STM32F407 (flash at 0x08000000). Run from this directory; the ELF files are
# checked in so tests do not need an ARM toolchain. Then run snapshot.py for each.
set -eu
for variant in "firmware link.ld" "firmware-stm32f4 link-stm32f4.ld"; do
    set -- $variant
    clang --target=thumbv7em-none-eabihf -mcpu=cortex-m4 -mfpu=fpv4-sp-d16 -mfloat-abi=hard \
        -O1 -g -gdwarf-5 -ffreestanding -fno-builtin -fno-unwind-tables -fno-asynchronous-unwind-tables \
        -fdebug-prefix-map="$(pwd)"=/firmware \
        -nostdlib -fuse-ld=lld -Wl,-T,"$2" -Wl,--build-id=none -Wl,-n \
        -o "$1.elf" startup.c main.c util.c
done
