/* The application, linked behind the bootloader. Keep in step with src/handoff.rs:
 * APP_ORIGIN = 32 KiB, APP_END = 128 KiB (the end of the zero-wait flash). */
MEMORY
{
    FLASH : ORIGIN = 0x00008000, LENGTH = 96K
    RAM : ORIGIN = 0x20000000, LENGTH = 32K
}

/* qingke-rt's link.x places sections through these aliases. */
REGION_ALIAS("REGION_TEXT", FLASH);
REGION_ALIAS("REGION_RODATA", FLASH);
REGION_ALIAS("REGION_DATA", RAM);
REGION_ALIAS("REGION_BSS", RAM);
REGION_ALIAS("REGION_HEAP", RAM);
REGION_ALIAS("REGION_STACK", RAM);
