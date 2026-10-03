/* ESOS platform/n308/k1-x/gcc.ld, cold-only loader contract.
   Pass --defsym=ENTRY_POINT=<reviewed esos-entry-point from host DT>.
   Linux's masked PM restart/resume entry is deliberately unsupported. */
ASSERT(DEFINED(ENTRY_POINT), "K1 requires host DT ENTRY_POINT")
ASSERT((ENTRY_POINT & 3) == 0, "K1 cold entry must be 4-byte aligned")
MEMORY {
  RAM (rwx) : ORIGIN = ENTRY_POINT, LENGTH = 2M
  RESOURCE_TABLE (rw) : ORIGIN = 0x302fc000, LENGTH = 16K
}
IRQ_STACK_SIZE = 4096;
INCLUDE common.ld
