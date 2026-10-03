OUTPUT_ARCH(riscv)
ENTRY(_start)

/* Runtime bounds only: no heap, guessed DT shared-memory length, or fake table. */
SECTIONS
{
  .init : ALIGN(4) { KEEP(*(.init)) } > RAM
  .text : ALIGN(64) { *(.text .text.*) } > RAM
  ASSERT(_start == ORIGIN(RAM), "cold entry does not match configured loader origin")
  .rodata : ALIGN(16) { *(.rodata .rodata.* .srodata .srodata.*) } > RAM
  .data : ALIGN(16) {
    __data_start = .;
    *(.data .data.*)
    __global_pointer$ = . + 0x800;
    *(.sdata .sdata.*)
    __data_end = .;
  } > RAM
  __data_load = LOADADDR(.data);
  .bss (NOLOAD) : ALIGN(16) {
    __bss_start__ = .;
    *(.sbss .sbss.* .bss .bss.*)
    *(COMMON)
    __bss_end__ = .;
  } > RAM
  .stack (NOLOAD) : ALIGN(16) {
    __StackLimit = .;
    . += DEFINED(MAIN_STACK_SIZE) ? MAIN_STACK_SIZE : 4096;
    __StackTop = .;
    __IrqStackLimit = .;
    . += IRQ_STACK_SIZE;
    __IrqStackTop = .;
    __runtime_end = .;
  } > RAM
  /* A real integration-owned table, if provided, lives at the vendor address.
     The memory region reserves 16KiB even when this section has no payload. */
  .resource_table : ALIGN(4) {
    __resource_table_start__ = .;
    KEEP(*(.resource_table))
    __resource_table_end__ = .;
  } > RESOURCE_TABLE
  .dtb_table : { *(.dtb_table) } > RAM
  ASSERT(SIZEOF(.dtb_table) == 0, "DTB placement is unresolved; supply a reviewed board linker")
  ASSERT(__runtime_end <= ORIGIN(RAM) + LENGTH(RAM), "runtime exceeds vendor 2MiB data bounds")
  ASSERT(SIZEOF(.resource_table) <= LENGTH(RESOURCE_TABLE), "resource table exceeds reserved region")
  ASSERT(ORIGIN(RAM) + LENGTH(RAM) <= ORIGIN(RESOURCE_TABLE) || ORIGIN(RESOURCE_TABLE) + LENGTH(RESOURCE_TABLE) <= ORIGIN(RAM), "RAM overlaps resource table")
  .eh_frame (NOLOAD) : { *(.eh_frame .eh_frame_hdr) } > RAM
  /DISCARD/ : { *(.comment) }
}
