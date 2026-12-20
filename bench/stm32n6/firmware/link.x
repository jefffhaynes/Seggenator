/*
 * The whole program lives in AXISRAM2 of an STM32N6 in development boot, where ST's
 * tools load first-stage programs too: code and data from 0x3418_0400, the stack below
 * 0x341F_FD00. The debugger loads the image and starts it from the vector table at its
 * start, so there is no flash and no copy-down.
 *
 * Everything, .bss included, is one loaded section: the image carries its zeroed
 * variables, and the program needs no start-up code to clear them.
 */
MEMORY
{
  SRAM : ORIGIN = 0x34180400, LENGTH = 255K
}

_stack_top = 0x341FFD00;

ENTRY(reset);

/* One loaded segment, without the ELF headers, which the linker would otherwise map into
 * the gap below the image and the debugger would then write to SRAM. */
PHDRS
{
  image PT_LOAD;
}

SECTIONS
{
  .image ORIGIN(SRAM) :
  {
    KEEP(*(.vector_table))
    *(.text .text.*)
    *(.rodata .rodata.*)
    . = ALIGN(4);
    *(.data .data.*)
    . = ALIGN(4);
    *(.bss .bss.*)
    *(COMMON)
    . = ALIGN(4);
  } > SRAM :image

  /DISCARD/ :
  {
    *(.ARM.exidx .ARM.exidx.*)
    *(.ARM.extab .ARM.extab.*)
  }
}

ASSERT(_stack_top > ADDR(.image) + SIZEOF(.image) + 4096, "no room left for the stack");
