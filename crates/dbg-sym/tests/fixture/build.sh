#!/bin/sh
# Rebuilds firmware.elf, the dbg-sym test fixture, with clang and ld.lld.
# Run from this directory; the ELF is checked in so tests do not need an ARM toolchain.
set -eu
clang --target=thumbv7em-none-eabihf -mcpu=cortex-m4 -mfpu=fpv4-sp-d16 -mfloat-abi=hard \
    -O1 -g -gdwarf-5 -ffreestanding -fno-builtin -fno-unwind-tables -fno-asynchronous-unwind-tables \
    -fdebug-prefix-map="$(pwd)"=/firmware \
    -nostdlib -fuse-ld=lld -Wl,-T,link.ld -Wl,--build-id=none -Wl,-n \
    -o firmware.elf startup.c main.c util.c
