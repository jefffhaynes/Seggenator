/* The bootloader, at the start of flash. Keep in step with ../probe-hs/src/handoff.rs:
 * BOOT_SIZE = 32 KiB. */
MEMORY
{
    FLASH : ORIGIN = 0x00000000, LENGTH = 32K
    RAM : ORIGIN = 0x20000000, LENGTH = 32K
}

/* qingke-rt's link.x places sections through these aliases. */
REGION_ALIAS("REGION_TEXT", FLASH);
REGION_ALIAS("REGION_RODATA", FLASH);
REGION_ALIAS("REGION_DATA", RAM);
REGION_ALIAS("REGION_BSS", RAM);
REGION_ALIAS("REGION_HEAP", RAM);
REGION_ALIAS("REGION_STACK", RAM);
