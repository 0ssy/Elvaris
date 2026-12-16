/* The image of a user program.
 *
 * The kernel loads the payload at USER_CODE_BASE (0x8000000000) and starts
 * it at the first byte, which is `_start` of `.text.start`. The code pages
 * are read-only once the program runs, so code and constants come first.
 *
 * The program data and its zeroed memory live in the data pages of the user
 * window, at 0x80000014000: the first four pages of the data region hold
 * the argument strings the kernel writes for the program.
 *
 * .bss is not stored in the file; the kernel zeroes the whole window before
 * it copies the payload, so it starts as zero.
 */
ENTRY(_start)
SECTIONS
{
  . = 0x8000000000;
  .text : { KEEP(*(.text.start)) *(.text .text.* .ltext .ltext.*) }
  .rodata : {
    *(.rodata .rodata.* .lrodata .lrodata.*)
    *(.data.rel.ro .data.rel.ro.*)
    *(.gcc_except_table .gcc_except_table.*)
  }
  /* The global offset table: the code reaches its data through it, because
   * the window is too far from the code for a 32-bit address. */
  .got : { *(.got) *(.got.plt) *(.igot .igot.plt) *(.got.plt) }
  . = ALIGN(4096);
  . = 0x8000014000;
  .data : {
    *(.data .data.* .ldata .ldata.*)
    . = ALIGN(8);
  }
  .bss : {
    *(.bss .bss.* .lbss .lbss.*)
    *(COMMON)
    . = ALIGN(8);
  }
  /DISCARD/ : { *(.eh_frame*) *(.comment) *(.note*) *(.debug*) *(.gcc_except_table*) }
}
