#!/bin/sh
# Rebuilds the dseg-sym test fixtures with clang and ld.lld: firmware.elf, linked for the
# engine's generic simulator (flash at 0), firmware-stm32f4.elf, the same code linked for
# an STM32F407 (flash at 0x08000000), and firmware-riscv.elf, the same code built for
# RV32IMAFC with its own startup code. Run from this directory; the ELF files are checked
# in so tests do not need these toolchains. Then run snapshot.py for each Cortex-M build
# and snapshot-riscv.py for the RISC-V one.
set -eu
for variant in "firmware link.ld" "firmware-stm32f4 link-stm32f4.ld"; do
    set -- $variant
    clang --target=thumbv7em-none-eabihf -mcpu=cortex-m4 -mfpu=fpv4-sp-d16 -mfloat-abi=hard \
        -O1 -g -gdwarf-5 -ffreestanding -fno-builtin -fno-unwind-tables -fno-asynchronous-unwind-tables \
        -fdebug-prefix-map="$(pwd)"=/firmware \
        -nostdlib -fuse-ld=lld -Wl,-T,"$2" -Wl,--build-id=none -Wl,-n \
        -o "$1.elf" startup.c main.c util.c
done
clang --target=riscv32-unknown-elf -march=rv32imafc -mabi=ilp32f -mno-relax \
    -O1 -g -gdwarf-5 -ffreestanding -fno-builtin -fno-unwind-tables -fno-asynchronous-unwind-tables \
    -fdebug-prefix-map="$(pwd)"=/firmware \
    -nostdlib -fuse-ld=lld -Wl,-T,link-riscv.ld -Wl,--build-id=none -Wl,-n \
    -o firmware-riscv.elf startup-riscv.c main.c util.c
