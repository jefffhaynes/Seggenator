/* Memory map of the dseg-sym test firmware built for RISC-V: 512 KiB of flash at 0 and
 * 128 KiB of RAM at 0x20000000, as in the Cortex-M build. */
MEMORY
{
    FLASH (rx) : ORIGIN = 0x00000000, LENGTH = 512K
    RAM (rwx) : ORIGIN = 0x20000000, LENGTH = 128K
}

ENTRY(_start)
_estack = ORIGIN(RAM) + 0x2000;

SECTIONS
{
    .text : { KEEP(*(.text.start)) *(.text*) *(.rodata*) *(.srodata*) } > FLASH
    _sidata = LOADADDR(.data);
    .data : { _sdata = .; *(.data*) *(.sdata*) . = ALIGN(4); _edata = .; } > RAM AT > FLASH
    .bss (NOLOAD) : { _sbss = .; *(.bss*) *(.sbss*) *(COMMON) . = ALIGN(4); _ebss = .; } > RAM
}
