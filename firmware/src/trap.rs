//! Cause decoding only; the full saved CSR remains untouched for trap restore.

/// N308 ECLIC puts EXCCODE in bits 11:0 and prior interrupt/privilege state
/// above it. Pinned NMSIS `core_feature_base.h:165-176` defines that layout;
/// ESOS `n308/riscv-interrupt.c:272-279` dispatches `mcause.b.exccode`.
pub const fn n308_interrupt_code(mcause: u32) -> Option<usize> {
    if mcause & (1 << 31) == 0 {
        None
    } else {
        Some((mcause & 0xfff) as usize)
    }
}

/// Standard RT24 RISC-V encoding: only the native XLEN interrupt bit is removed.
pub const fn rt24_interrupt_code(mcause: usize) -> Option<usize> {
    let interrupt = 1usize << (usize::BITS - 1);
    if mcause & interrupt == 0 {
        None
    } else {
        Some(mcause & !interrupt)
    }
}
