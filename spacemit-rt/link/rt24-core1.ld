/* ESOS platform/rt24/os1_rcpu/gcc.ld; FIT entry 0x100800000. */
MEMORY {
  RAM (rwx) : ORIGIN = 0x100800000, LENGTH = 2M
  RESOURCE_TABLE (rw) : ORIGIN = 0x100cfc000, LENGTH = 16K
}
IRQ_STACK_SIZE = 0;
INCLUDE common.ld
