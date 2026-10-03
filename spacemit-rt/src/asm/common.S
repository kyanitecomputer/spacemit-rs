// SPDX-License-Identifier: Apache-2.0
// Based on pinned ESOS startup/context contracts; see README source citations.
// Original context code: Copyright (c) 2006-2023 RT-Thread Development Team;
// Copyright (c) 2019-Present Nuclei Limited. All rights reserved.
.equ REG_BYTES, {regbytes}
.equ FP_BYTES, {fpbytes}
.equ FRAME_BYTES, 40 * REG_BYTES + 32 * FP_BYTES
.equ EXPECTED_HART, {hart}
// Thin/fat LTO can assemble global_asm without the original module F/D flags.
// Make the vendor ISA requirement explicit inside this assembly unit.
.if FP_BYTES == 8
.option arch, +f, +d
.else
.option arch, +f
.endif

.macro STORE reg, offset
.if REG_BYTES == 8
    sd \reg, \offset(sp)
.else
    sw \reg, \offset(sp)
.endif
.endm
.macro LOAD reg, offset
.if REG_BYTES == 8
    ld \reg, \offset(sp)
.else
    lw \reg, \offset(sp)
.endif
.endm

// Every GPR used by glue and every FP register survives an asynchronous trap.
// Saving mstatus before FP stores retains the interrupted FS state.
.macro SAVE_FRAME eclic
.if \eclic
    csrrw sp, 0x349, sp // Nuclei MSCRATCHCSWL, not standard mscratch
.endif
    addi sp, sp, -FRAME_BYTES
.irp n,1,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    STORE x\n, (8+\n)*REG_BYTES
.endr
    STORE zero, 8*REG_BYTES
    addi t0, sp, FRAME_BYTES
    STORE t0, 10*REG_BYTES
    csrr t0, mstatus
    STORE t0, 1*REG_BYTES
    csrr t0, mtval
    STORE t0, 3*REG_BYTES
    STORE zero, 6*REG_BYTES
    STORE zero, 7*REG_BYTES
.if \eclic
    // Vendor PUSH CSRs save into immediate word offsets (0,2,4 here).
    csrrwi zero, 0x7ef, 0 // PUSHMEPC
    csrrwi zero, 0x7ee, 2 // PUSHMCAUSE
    csrrwi zero, 0x7eb, 4 // PUSHMSUBM
.else
    csrr t0, mepc
    STORE t0, 0*REG_BYTES
    csrr t0, mcause
    STORE t0, 2*REG_BYTES
    STORE zero, 4*REG_BYTES
.endif
    frcsr t0
    STORE t0, 5*REG_BYTES
.irp n,0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
.if FP_BYTES == 8
    fsd f\n, (40*REG_BYTES+\n*FP_BYTES)(sp)
.else
    fsw f\n, (40*REG_BYTES+\n*FP_BYTES)(sp)
.endif
.endr
.endm

.macro RESTORE_FRAME eclic
    // Hooks must not re-enable MIE. Restore FPU before restoring FS state.
.irp n,0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
.if FP_BYTES == 8
    fld f\n, (40*REG_BYTES+\n*FP_BYTES)(sp)
.else
    flw f\n, (40*REG_BYTES+\n*FP_BYTES)(sp)
.endif
.endr
    LOAD t0, 5*REG_BYTES
    fscsr t0
.if \eclic
    LOAD t0, 4*REG_BYTES
    csrw 0x7c4, t0 // MSUBM
    LOAD t0, 2*REG_BYTES
    csrw mcause, t0
.endif
    LOAD t0, 0*REG_BYTES
    csrw mepc, t0
    LOAD t0, 1*REG_BYTES
    csrw mstatus, t0
.irp n,1,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    LOAD x\n, (8+\n)*REG_BYTES
.endr
    addi sp, sp, FRAME_BYTES
.if \eclic
    csrrw sp, 0x349, sp
.endif
    mret
.endm

.section .text.runtime_init,"ax"
.balign 4
spacemit_rt_memory_init:
    // ELF loader normally loads data in-place. Also support distinct LMA/VMA.
    la t0, __data_load
    la t1, __data_start
    la t2, __data_end
    beq t0, t1, 2f
1:
    bgeu t1, t2, 2f
    lbu t3, 0(t0)
    sb t3, 0(t1)
    addi t0, t0, 1
    addi t1, t1, 1
    j 1b
2:
    la t0, __bss_start__
    la t1, __bss_end__
3:
    bgeu t0, t1, 4f
    sb zero, 0(t0)
    addi t0, t0, 1
    j 3b
4:
    ret

spacemit_rt_enter:
    csrr a0, mhartid
    call spacemit_rt_initialize
    csrr a0, mhartid
    call spacemit_rt_main
spacemit_rt_park:
    csrci mstatus, 8
5:
    wfi
    j 5b
