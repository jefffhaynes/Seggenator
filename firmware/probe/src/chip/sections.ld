/* Sections shared by every image on this chip. An image's own script defines FLASH and RAM and
 * then includes this one. */

ENTRY(image_entry)

link_stack_size = 4K;

SECTIONS
{
    .vectors :
    {
        KEEP(*(.vectors.entry))
        /* The bootloader compares this with what it receives, to notice a file that is not whole. */
        LONG(link_image_length)
        KEEP(*(.vectors.table))
    } >FLASH

    .text :
    {
        *(.text .text.*)
    } >FLASH

    .rodata :
    {
        *(.rodata .rodata.* .srodata .srodata.*)
        . = ALIGN(4);
    } >FLASH

    /* First in RAM, so that a stack that grows too far runs out of memory instead of quietly
     * overwriting variables. */
    .stack (NOLOAD) :
    {
        . += link_stack_size;
        . = ALIGN(16);
        link_stack_top = .;
    } >RAM

    .data :
    {
        link_data_start = .;
        *(.data .data.*)
        /* The global pointer reaches 2 KiB either way with a single instruction. */
        PROVIDE(__global_pointer$ = . + 0x800);
        *(.sdata .sdata.*)
        . = ALIGN(4);
        link_data_end = .;
    } >RAM AT>FLASH
    link_data_source = LOADADDR(.data);
    /* The initial values are the last thing in flash. */
    link_image_length = LOADADDR(.data) + SIZEOF(.data) - ORIGIN(FLASH);

    .bss (NOLOAD) :
    {
        link_bss_start = .;
        *(.sbss .sbss.* .bss .bss.* COMMON)
        . = ALIGN(4);
        link_bss_end = .;
    } >RAM

    /* Objects that need code to run before main() would land here. The start-up code does not
     * run any, so every object with static storage has to be constinit. */
    .init_array :
    {
        link_constructors_start = .;
        KEEP(*(.preinit_array .init_array .init_array.* .ctors .ctors.*))
        link_constructors_end = .;
    } >FLASH
    ASSERT(link_constructors_start == link_constructors_end, "a static object needs a constructor to run: make it constinit")

    /* The C library calls this to get memory for malloc. */
    ASSERT(!DEFINED(_sbrk), "something uses the heap: there is none")

    /DISCARD/ :
    {
        *(.eh_frame .eh_frame_hdr .fini_array .fini_array.* .comment)
    }
}
