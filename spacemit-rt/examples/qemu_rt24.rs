//! Executes generic RV64 startup/trap behavior on QEMU virt, NOT SpacemiT silicon.
#![no_std]
#![no_main]

use spacemit_rt::TrapFrame;

#[used]
#[unsafe(no_mangle)]
static mut QEMU_DATA: [u8; 5] = [1, 2, 3, 4, 5];
#[used]
#[unsafe(no_mangle)]
static mut QEMU_BSS: [u8; 7] = [0; 7];

#[unsafe(no_mangle)]
pub extern "C" fn spacemit_rt_initialize(hart: usize) {
    let expected = if cfg!(feature = "rt24-core1") { 1 } else { 0 };
    // The harness poisons QEMU_BSS before startup to exercise the clear loop.
    let data = unsafe { core::ptr::read_volatile(&raw const QEMU_DATA) };
    let bss = unsafe { core::ptr::read_volatile(&raw const QEMU_BSS) };
    if hart != expected || data != [1, 2, 3, 4, 5] || bss != [0; 7] {
        unsafe { qemu_fail() }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn spacemit_rt_main(_hart: usize) -> ! {
    unsafe { qemu_context_test() }
}

// Ensure the Rust/assembly frame contract is compiled into this fixture as well.
const _: () = assert!(core::mem::size_of::<TrapFrame>() == 576);

unsafe extern "C" {
    fn qemu_context_test() -> !;
    fn qemu_fail() -> !;
}

core::arch::global_asm!(
    r#"
.option arch, +f, +d
.section .text.qemu,"ax"
.balign 4
.global qemu_context_test
qemu_context_test:
    // The first byte beyond the 7-byte BSS must not be cleared by a word loop.
    la t0, __bss_end__
    lbu t1, 0(t0)
    li t0, 0xa5
    bne t0, t1, qemu_fail
    li t0, 0x123
.irp n,0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    fmv.d.x f\n, t0
.endr
    li t0, 0x60 // legal RUP rounding mode; check fcsr, not just FP bits
    fscsr t0
.irp n,1,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    li x\n, 0x123
.endr
.option push
.option norvc
    ebreak // hook advances saved mepc by exactly 4 bytes
.option pop
    // Check t0/t1 before using them as scratch registers.
    bne t0, t1, qemu_fail
    li t0, 0x123
.irp n,1,3,4,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    bne x\n, t0, qemu_fail
.endr
.irp n,0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    fmv.x.d t1, f\n
    bne t1, t0, qemu_fail
.endr
    frcsr t0
    li t1, 0x60
    bne t0, t1, qemu_fail
    li a1, 0x20026 // ADP_Stopped_ApplicationExit
    j qemu_exit

.global spacemit_rt_trap
spacemit_rt_trap:
    bnez a0, qemu_fail // standard trap kind
    andi t0, a1, 15
    bnez t0, qemu_fail // C ABI stack/frame alignment
    addi t0, a1, 576
    ld t1, 80(a1) // saved trap-entry SP (x[2])
    bne t0, t1, qemu_fail
    ld t0, 16(a1) // mcause
    li t1, 3 // breakpoint exception
    bne t0, t1, qemu_fail
    ld t0, 0(a1)
    addi t0, t0, 4
    sd t0, 0(a1)
    // Deliberately clobber FP state and GPRs, even callee-saved registers.
    // The outer asynchronous trap frame must restore the interrupted state.
    li t0, 0x456
.irp n,0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    fmv.d.x f\n, t0
.endr
    fscsr zero
.irp n,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    li x\n, 0x456
.endr
    ret

.global qemu_fail
qemu_fail:
    li a1, 0x20023 // ADP_Stopped_RunTimeErrorUnknown
qemu_exit:
    addi sp, sp, -16
    sd a1, 0(sp)
    li t0, 0x20026
    xor t0, t0, a1
    snez t0, t0
    sd t0, 8(sp)
    mv a1, sp
    li a0, 0x20 // semihosting SYS_EXIT_EXTENDED with [reason, status]
.balign 4
.option push
.option norvc
    slli zero, zero, 31
    ebreak
    srai zero, zero, 7
.option pop
1:  j 1b
"#
);

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo<'_>) -> ! {
    unsafe { qemu_fail() }
}
