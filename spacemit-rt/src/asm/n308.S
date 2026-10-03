// SPDX-License-Identifier: Apache-2.0
// Adapted from ESOS Nuclei startup contracts; see README.
// Copyright (c) 2019 Nuclei Limited. All rights reserved.
.section .init,"ax"
.balign 4
.global _start
.global Reset_Handler
.type Reset_Handler,@function
_start:
Reset_Handler:
    // Normal Linux start enters the configured cold DT entry directly.
    // The separately masked PM restart/resume path is NOT supported.
    csrci mstatus, 8
    csrr t0, mhartid
    bnez t0, spacemit_rt_park
.option push
.option norelax
    la gp, __global_pointer$
.option pop
    la sp, __StackTop
    li tp, 0
    // Vendor context_gcc.S initializes this only when starting scheduler.
    // Bare metal has no scheduler: establish a dedicated IRQ stack here.
    la t0, __IrqStackTop
    csrw mscratch, t0
    li t0, 0x200 // MMISC_CTL_NMI_CAUSE_FFF
    csrs 0x7d0, t0
    la t0, vector_base
    csrw 0x307, t0 // MTVT
    la t0, irq_entry
    ori t0, t0, 1
    csrw 0x7ec, t0 // MTVT2 common non-vector entry enabled
    la t0, early_exc_entry
    ori t0, t0, 3
    csrw mtvec, t0 // ECLIC mode, not standard vectored mode
    li t0, 0x6000
    csrc mstatus, t0
    li t0, 0x2000
    csrs mstatus, t0
    fscsr zero
    csrci 0x320, 5 // enable mcycle/minstret
    call spacemit_rt_memory_init
    csrr a0, mhartid
    call spacemit_rt_initialize
    la t0, exc_entry
    ori t0, t0, 3
    csrw mtvec, t0
    li t0, 8 // MMISC_CTL_BPU
    csrs 0x7d0, t0
    csrr a0, mhartid
    call spacemit_rt_main
    j spacemit_rt_park

.section .text.vector,"ax"
.balign 64
.global vector_base
vector_base:
    // Reserved vector0 is fatal: do not emulate ESOS __cpu_resume_enter.
.option push
.option norvc
    j spacemit_rt_park
.option pop
.rept 68
    .word irq_entry
.endr

.section .text.trap,"ax"
.balign 64
early_exc_entry:
    j spacemit_rt_park
.balign 64
.global exc_entry
.type exc_entry,@function
exc_entry:
    SAVE_FRAME 1
    li a0, 1
    mv a1, sp
    call spacemit_rt_trap
    RESTORE_FRAME 1
.balign 4
.global irq_entry
.type irq_entry,@function
irq_entry:
    SAVE_FRAME 1
    li a0, 2
    mv a1, sp
    call spacemit_rt_trap
    RESTORE_FRAME 1
