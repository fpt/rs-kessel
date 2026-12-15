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

    /* The frame's hot functions, run from SRAM: the interpreter's loop,
     * draw3d, and each triangle's way to the GPU. From flash they share a
     * 16 KB XIP cache with everything else; the board measured all of
     * kessel-vm, -3d and -xa in SRAM (43 KB) at draw3d -13..-20% and
     * the VM -5..-33%, and these are the functions behind that, at half
     * the heap. Named by their mangled section's stable tail; one that
     * stops matching just runs from flash again. Copied at reset like
     * .data. Before .text, because a section goes to the first rule that
     * matches it; after .uninit, which must stay at the start of RAM. */
    .ramtext : ALIGN(4)
    {
        __sramtext = .;
        *(.text.*2Vm10run_vector)
        *(.text.*3Gte4draw)
        *(.text.*4Mat33mul .text.*4Mat35euler .text.*8MeshView6vertex)
        *(.text.*4Tang*Accelerator3tri)
        *(.text.*2Xa*Accelerator3tri .text.*2Xa*Accelerator3end)
        *(.text.*9translate10emit_scene .text.*4hstx4pack)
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
