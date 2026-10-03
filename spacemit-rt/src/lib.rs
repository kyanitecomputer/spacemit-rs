#![no_std]
//! Independent, single-hart images; no allocator and no implicit readiness signal.
//! See the crate README for linker arguments and mandatory integration hooks.

#[cfg(test)]
extern crate std;

pub mod boot;

#[cfg(any(
    all(feature = "n308", feature = "rt24-core0"),
    all(feature = "n308", feature = "rt24-core1"),
    all(feature = "rt24-core0", feature = "rt24-core1")
))]
compile_error!("select exactly one startup target");

#[cfg(all(feature = "n308", not(target_arch = "riscv32"), target_os = "none"))]
compile_error!("N308 requires riscv32imafc-unknown-none-elf");
#[cfg(all(
    any(feature = "rt24-core0", feature = "rt24-core1"),
    not(target_arch = "riscv64"),
    target_os = "none"
))]
compile_error!("RT24 requires riscv64gc-unknown-none-elf");

/// Assembly-owned trap frame. `mepc` can be advanced by the dispatcher.
/// Do not change mstatus, reserved fields, or `x[0]`/`x[2]`. `x[2]` records the
/// trap-entry stack *after* the N308 hardware stack swap, not the task SP.
/// N308 hooks must never enable nested interrupts; NMI recovery is unsupported.
#[repr(C, align(16))]
pub struct TrapFrame {
    pub mepc: usize,
    pub mstatus: usize,
    pub mcause: usize,
    pub mtval: usize,
    pub msubm: usize,
    pub fcsr: usize,
    reserved: [usize; 2],
    pub x: [usize; 32],
    /// Raw F-register bits; F on RV32, D on RV64.
    #[cfg(target_pointer_width = "32")]
    pub f: [u32; 32],
    #[cfg(target_pointer_width = "64")]
    pub f: [u64; 32],
}

/// `spacemit_rt_trap` kind: standard RT24 trap (inspect mcause high bit).
pub const TRAP_STANDARD: usize = 0;
/// N308 exception/NMI entry; not a standard mtvec interrupt.
pub const TRAP_ECLIC_EXCEPTION: usize = 1;
/// N308 vectored or non-vectored IRQ entry (ECLIC ID in mcause).
pub const TRAP_ECLIC_INTERRUPT: usize = 2;

#[cfg(all(feature = "n308", target_arch = "riscv32"))]
core::arch::global_asm!(
    include_str!("asm/common.S"),
    include_str!("asm/n308.S"),
    regbytes = const 4,
    fpbytes = const 4,
    hart = const 0,
);

#[cfg(all(
    any(feature = "rt24-core0", feature = "rt24-core1"),
    target_arch = "riscv64"
))]
core::arch::global_asm!(
    include_str!("asm/common.S"),
    include_str!("asm/rt24.S"),
    regbytes = const 8,
    fpbytes = const 8,
    hart = const if cfg!(feature = "rt24-core1") { 1 } else { 0 },
);

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn frame_matches_assembly_offsets_and_alignment() {
        let word_bytes = size_of::<usize>();
        assert_eq!(core::mem::offset_of!(TrapFrame, x), 8 * word_bytes);
        assert_eq!(core::mem::offset_of!(TrapFrame, f), 40 * word_bytes);
        assert_eq!(size_of::<TrapFrame>(), 72 * word_bytes);
        assert_eq!(align_of::<TrapFrame>(), 16);
    }
}
