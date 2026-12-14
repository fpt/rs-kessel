/* RP2350 (Pico 2) memory map for an image that runs from flash (XIP).
 *
 * The boot ROM looks for a block holding an IMAGE_DEF in the first 4 KB of
 * flash; without one it ignores the image and comes back as the BOOTSEL drive.
 * The IMAGE_DEF here has no VECTOR_TABLE item, so the ROM takes the vector
 * table from the start of the image: the table goes first, the block right
 * after it. kessel-uf2 refuses a flash image whose first 4 KB has no block.
 */

MEMORY
{
    FLASH : ORIGIN = 0x10000000, LENGTH = 4M     /* Pico 2: 4 MB QSPI */
    RAM   : ORIGIN = 0x20000000, LENGTH = 512K   /* SRAM0-7, striped */
}

ENTRY(reset);
EXTERN(VECTORS);
EXTERN(IMAGE_DEF);

/* Full descending stack from the top of the striped SRAM, 32 KB of it; the
 * heap is everything between .bss and the stack. `reset` sets MSPLIM to
 * __heap_end, so a stack that outgrows its 32 KB faults instead of writing
 * over the heap. */
__stack_top = ORIGIN(RAM) + LENGTH(RAM);
__heap_end = __stack_top - 32K;

SECTIONS
{
    .vector_table ORIGIN(FLASH) :
    {
        LONG(__stack_top);
        KEEP(*(.vector_table));
    } > FLASH

    .start_block : ALIGN(4)
    {
        KEEP(*(.start_block));
    } > FLASH

    ASSERT(ADDR(.start_block) + SIZEOF(.start_block) <= ORIGIN(FLASH) + 4096,
           "the IMAGE_DEF block must lie in the first 4 KB of flash")

    /* The diagnostic record (src/diag.rs): first in RAM so its address does
     * not move between builds, and never cleared, so it outlives a watchdog
     * reset and the next boot can report what the last one died of. */
    .uninit (NOLOAD) : ALIGN(8)
    {
        KEEP(*(.uninit .uninit.*));
        . = ALIGN(8);
    } > RAM

    /* The game's hot code, run from SRAM: the VM, the 3D engine and xa's
     * backend. From flash it runs through a 16 KB cache that the three
     * together (~26 KB) and everything between them do not fit, and the
     * board measured ~150 cycles a VM instruction. Copied at reset like
     * .data. Before .text, because a section goes to the first rule that
     * matches it; after .uninit, which must stay at the start of RAM. */
    .ramtext : ALIGN(4)
    {
        __sramtext = .;
        *(.text.*kessel_vm* .text.*kessel_3d* .text.*kessel_xa*);
        . = ALIGN(4);
        __eramtext = .;
    } > RAM AT > FLASH
    __siramtext = LOADADDR(.ramtext);

    .text : ALIGN(4)
    {
        *(.text .text.*);
    } > FLASH

    .rodata : ALIGN(4)
    {
        *(.rodata .rodata.*);
        . = ALIGN(4);
    } > FLASH

    .data : ALIGN(4)
    {
        __sdata = .;
        *(.data .data.*);
        . = ALIGN(4);
        __edata = .;
    } > RAM AT > FLASH
    __sidata = LOADADDR(.data);

    .bss (NOLOAD) : ALIGN(4)
    {
        __sbss = .;
        *(.bss .bss.*);
        *(COMMON);
        . = ALIGN(4);
        __ebss = .;
    } > RAM

    ASSERT(__ebss + 128K <= __heap_end, "less than 128 KB left for the heap")

    /DISCARD/ :
    {
        *(.ARM.exidx .ARM.exidx.*);
        *(.ARM.extab.*);
    }
}
