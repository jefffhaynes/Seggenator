/* The application's memory layout. `Handoff` in chip/handoff.hpp has the same flash bounds. */

MEMORY
{
    FLASH (rx)  : ORIGIN = 0x00008000, LENGTH = 96K
    RAM   (rwx) : ORIGIN = 0x20000000, LENGTH = 32K
}

INCLUDE sections.ld
