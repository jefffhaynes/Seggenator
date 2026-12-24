/* The application's memory layout. `Handoff` in chip/handoff.hpp has the same flash bounds: 96 KiB
 * less the last page, where the bootloader describes the image. */

MEMORY
{
    FLASH (rx)  : ORIGIN = 0x00008000, LENGTH = 96K - 256
    RAM   (rwx) : ORIGIN = 0x20000000, LENGTH = 32K
}

INCLUDE sections.ld
