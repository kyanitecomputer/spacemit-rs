// SPDX-License-Identifier: Apache-2.0
// Based on ESOS RT24 startup/trap contracts; see README.
// Original trap code: Copyright (c) 2006-2023 RT-Thread Development Team.
.section .init,"ax"
.balign 4
.global _start
.type _start,@function
_start:
    csrci mstatus, 8
    csrw mie, zero
    csrw mip, zero
    // Each RT24 image owns its own hart; hart 1 is NOT a secondary SMP hart.
    csrr t0, mhartid
    li t1, EXPECTED_HART
    bne t0, t1, spacemit_rt_park
.option push
.option norelax
    la gp, __global_pointer$
.option pop
    la sp, __StackTop
    li tp, 0 // no TLS runtime
    la t0, trap_entry
    csrw mtvec, t0
    li t0, 0x6000
    csrc mstatus, t0
    li t0, 0x2000 // FS Initial; C writes FS bits but erroneously says disable
    csrs mstatus, t0
    fscsr zero
    call spacemit_rt_memory_init
    j spacemit_rt_enter

.section .text.trap,"ax"
.balign 4
.global trap_entry
.type trap_entry,@function
trap_entry:
    SAVE_FRAME 0
    li a0, 0
    mv a1, sp
    call spacemit_rt_trap
    RESTORE_FRAME 0
