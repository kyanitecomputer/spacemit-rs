# spacemit-rt

Allocator-free `no_std`, edition-2024 startup/trap glue for **independent** K1
N308 and K3 RT24 core0/core1 images. Default features install no startup.
This is source-backed implementation plus host/emulator/link validation, **not
silicon bring-up, Linux communication certification, or ESOS/PM replacement**.

## Integration contract

Select exactly one feature and its built-in hard-float target:

| Feature | Rust target | Link script | Cold entry | Resource-table reservation |
|---|---|---|---|---|
| `n308` | `riscv32imafc-unknown-none-elf` (ilp32f) | `n308.ld` | host-DT `ENTRY_POINT` | `0x302fc000`, 16KiB |
| `rt24-core0` | `riscv64gc-unknown-none-elf` (lp64d) | `rt24-core0.ld` | `0x100200000`, hart0 | `0x1006fc000`, 16KiB |
| `rt24-core1` | same | `rt24-core1.ld` | `0x100800000`, **hart1** | `0x100cfc000`, 16KiB |

The crate's build script supplies its linker scripts on Cargo's linker search
path, including when consumed as a Git dependency. Pass `-T<selected-script>`
to the linker; no sibling checkout or manual `-L` is needed. K1 also requires
`--defsym=ENTRY_POINT=<reviewed host esos-entry-point>` **before** the script.
The K1 cold `Reset_Handler`/`_start` is placed at the supplied 4-byte-aligned DT
origin in a separate first `.init` section; ECLIC vectors are separately
64-byte aligned. Linux's PM restart masks low entry bits and enters a different
resume path: that path is explicitly unsupported, not a restriction on cold DT
entries. Do not infer a board address from the synthetic link tests.
RAM/data bounds are 2MiB, not the entire five-MB vendor allocation. Stacks are
16-byte aligned, 4KiB main stack plus a separate 4KiB N308 IRQ stack. No heap.
The linker reserves the resource-table region but creates **no protocol
payload**. A real RPMsg integration must supply its own validated
`.resource_table` bytes there. The zero-size section in a link-only fixture
is not an RPMsg advertisement. Do not truncate K3 ELF64 pointers to wire u32
addresses. DTB sections deliberately fail linking until placement is reviewed.

Provide these mandatory exported symbols (see the link-only example):

```rust,ignore
#[unsafe(no_mangle)]
pub extern "C" fn spacemit_rt_initialize(hart: usize) { /* actual board setup */ }
#[unsafe(no_mangle)]
pub extern "C" fn spacemit_rt_main(hart: usize) -> ! { /* actual firmware */ }
#[unsafe(no_mangle)]
pub extern "C" fn spacemit_rt_trap(kind: usize, frame: &mut spacemit_rt::TrapFrame) {
    /* acknowledge/controller-dispatch IRQ, or diagnose exception */
}
```

There are no successful dummy/default handlers. Unresolved hooks fail linking.
Startup disables global interrupts, establishes GP/SP (TP=0; no TLS), initializes
FS/fcsr, copies data if LMA differs from VMA, clears BSS byte-exactly, and calls
initialization before main. ELF data is normally loaded in place. Unexpected
hart IDs park; **hart1 is accepted as the primary hart of core1's image**. Each
image exclusively owns its data/BSS; this is not an SMP runtime.

`initialize` must implement reviewed board/controller/timer/mailbox/cache setup
using the generated PAC, keep global MIE masked until returning, and halt on
setup failure rather than continue or signal ready. No handwritten MMIO
register blocks are present.
RT24 installs standard direct `mtvec`; the hook distinguishes interrupts via
mcause's high bit, handles software/timer interrupts and PLIC claim/complete.
N308 configures vendor `mtvt`, `mtvt2`, ECLIC mtvec mode3, NMI routing, counters
and BPU. Its 69-entry table sends all IRQ IDs through the common saved-context
hook; dispatch by ECLIC mcause ID, not PLIC or standard-mode vector rules.
External mapping begins at ID19 in vendor startup; board routing is still the
integration's responsibility. N308 stack swap and PUSHMEPC/PUSHMCAUSE/PUSHMSUBM
are vendor CSR operations, not standard RISC-V CSRs.

Both backends preserve all GPRs except the implicit SP/constant x0, all 32
F-registers (F32 on N308/D64 on RT24), fcsr, mepc and mstatus; N308 additionally
preserves mcause/msubm. `TrapFrame` is **not the RT-Thread scheduler ABI**, nor a
shared-memory wire format (thus no zerocopy wire structure is needed here).
Only mepc or explicitly intended integer/FP result registers may be changed by
a handler. Never change reserved fields, x[0]/x[2], or interrupt/FS control
state. Clear the interrupt source before returning; do not blindly advance an
unknown instruction's PC. Hooks must not enable nested interrupts, use TLS,
unwind, or disable FS. N308 NMI recovery and nested fault recovery are not
supported. Stack usage and interrupt latency need hardware measurement.
No critical-section implementation is installed: choose one coherent single-
hart backend in the HAL/integration, do not independently install two backends
or assume masking MIE masks NMIs or excludes Linux's shared-memory accesses.

## Readiness is not management success

`boot::{RT24_CORE0, RT24_CORE1, n308_plan}` expose read-only address/layout plans.
`BootPlan::validate` checks ranges/overflow/overlap, ELF class, loader entry,
cold-entry alignment and actual hart. It does not parse DT, validate ELF load
segments, or prove AP/RCPU aliasing or cache coherency.

`boot::signal_ready` accepts only explicitly RPMI-disabled **core1**, after
board/memory-cache/interrupt-mailbox prerequisites are attested and host PM
paths are disabled. Supply a generated-PAC `BootIo` adapter: read flag,
publication barrier, write `1`. It verifies that SPL cleared the flag first.
Core0 uses **CORE1_BOOT_ENTRY_LO (`0xc088008c`)**, whereas core1 uses
**CORE0_BOOT_ENTRY_LO (`0xc088007c`)**. These registers are repurposed by the
loader; never acknowledge by writing the running core's own entry register.
The callback barrier must cover device ordering and prior cache maintenance;
a volatile write alone does not establish noncoherent shared-memory visibility.

Core0's normal API **always refuses** readiness. A Base-only RPMI loop is not
sufficient: OpenSBI HSM discovery and real hart-start are essential for normal
AP multicore boot. Full management-ready is intentionally unavailable. The
separately named **unsafe** `signal_experimental_lab_ready` is only for a
controlled core0 lab with OpenSBI HSM and **all** host management consumers,
RPMI configuration, and PM paths disabled. Its attestations are not automatic
configuration; SPL sees the same flag and cannot tell lab-ready from real
management-ready. Do not use this override in a normal boot image. UART setup
alone satisfies neither readiness API. No startup hook signals ready itself.
K1 has no such register handshake API; Linux's RPMsg PM/snapshot acknowledgement
is a separate unsupported contract, not a reason to fabricate table flags.

## Validation

From the workspace root, run `bash spacemit-rt/tests/smoke.sh` with the two Rust
targets installed, LLVM readelf/objdump, QEMU riscv64 and GNU timeout available.
It runs seven behavioral/layout host tests, release+LTO link smoke for all
three images, checks ELF entries, `_start` and the first `.init` address plus
ilp32f/lp64d flags, rejects missing, overlapping and misaligned K1 cold entries,
and accepts a representative non-64KiB-aligned DT entry (`0x30800004`). That
probe also checks `Reset_Handler` agrees with the ELF/DT origin and ECLIC
`vector_base` remains separately 64-byte aligned; ELF copies, symbols and
disassembly are retained with the reports. It then **executes generic RV64
startup/trap behavior** under QEMU virt for
hart0 and hart1 at the vendor ELF addresses. A test-only modified linker gives
data a different LMA; QEMU loads it there. Tests check the five-byte data copy,
seven-byte poisoned BSS clear without clearing its guard byte, stack/frame
alignment, saved SP, breakpoint mepc advance/mret, every saved GPR, all FPRs and
fcsr after deliberate handler clobbering. QEMU semihosting is test-only; it
never signals a SpacemiT ready flag. QEMU uses sparse 2304MiB virt RAM to cover
addresses above 4GiB, **not** a claimed SpacemiT memory map. N308 ECLIC cannot be
executed by this QEMU machine: it is source-reviewed and cross-linked only.
Artifacts are under `target/spacemit-rt-validation` (or `CARGO_TARGET_DIR`).

Also run `cargo fmt -p spacemit-rt -- --check` and
`cargo clippy -p spacemit-rt --lib --tests -- -D warnings`.
Recovery validation used Rust/Cargo 1.98.1 and QEMU 11.1.1; the workspace's
Rust requirement is now 1.98.1; no whole-project 1.85 compatibility is claimed.
Rust does not expose F/D through stable `cfg(target_feature)` here; `build.rs`
checks the supported built-in triples/ABIs instead. `.option arch` explicitly
enables F/D in global assembly because release LTO can lose module ISA flags.
Do not override target ABI/features or use a custom/soft-float target.

## Exact vendor evidence and deliberate differences

ESOS citations are relative to `/tmp/spacemit-research/esos-full`, pinned
**e0b8d955bdc84957da3b7bba8c89e35ee0d27c2b**:

- `libcpu/risc-v/spacemit/rt24/startup_gcc.S:3-73`: disable mie/mip, direct mtvec,
  GP/SP, FS bits, BSS, SystemInit/entry. We also explicitly mask global MIE,
  initialize fcsr and data, validate hart identity, and keep register values
  unspecified except required ABI/runtime state (not C's register-zero sweep).
- `libcpu/risc-v/spacemit/rt24/interrupt_gcc.S:18-115`, `cpuport.h:19-49`,
  `context_gcc.S` context restore, `trap.c:98-113`: integer/FP preservation and
  standard machine soft/timer/external dispatch. We do not import its scheduler
  switch, SMP interrupt stacks, or RT-Thread frame. We additionally preserve
  fcsr and GP. Peripheral claim/clear belongs to the real integration hook.
- `libcpu/risc-v/spacemit/n308/startup_gcc.S:40-114,127-244`: vector0 and IDs,
  GP/SP, MMISC_CTL, mtvt/mtvt2, mode3, FS, BSS, SystemInit, BPU.
  `interrupt_gcc.S:50-146,164-239`: MSCRATCHCSWL swap, PUSH CSRs, msubm/mepc/
  mcause restore, exception/non-vector entries.
  `context_gcc.S:40-44`: initialize interrupt stack in mscratch. We do this at
  reset, since there is no scheduler. We retain the vendor CSR semantics but
  use a full integer/F/fcsr frame rather than its caller-only frame. Cold
  Reset_Handler is at DT origin, not conflated with vendor vector0 resume. We
  do not emulate `__cpu_resume_enter` or vector software context switching.
- `components/nmsis/core/include/riscv_encoding.h:222-225,893-928` supplies exact
  Nuclei bit/CSR numbers used by assembly (CPU CSRs are not MMIO PAC blocks).
- Both `riscv-system-init.c` files: board-dependent timer/controller setup;
  N308 discovers IRegion and applies cache configuration. This is a mandatory
  integration task, not silently substituted by successful no-op SystemInit.
- `bsp/spacemit/platform/{n308/k1-x,rt24/os0_rcpu,rt24/os1_rcpu}/gcc.ld:15-25`
  and `.data/.bss/.resource_table` sections, corresponding `link_stacksize.lds`:
  2MiB bounds, 16KiB resource reservations, 4096-byte stacks.
- `bsp/spacemit/drivers/rpmi/spacemit-rpmi.c:177-259`: fail on configuration/
  registration errors, then write **opposite** core low-entry register after
  service initialization; core1 also acknowledges when RPMI is disabled.
- `/tmp/spacemit-research/k3-rproc.c:98-163`: boot entry high/low, configured hart,
  cleared opposite flag, reset/wakeup and ~6s poll; `:168-191` stop/reset/running
  are TODOs. A returned zero is not a reliable bring-up success signal.
- `/tmp/spacemit-research/spl-k3.c:651-716`: `rcpu0-fw`/`rcpu1-fw` decompression,
  ELF load and start before AP boot; preserve vendor ELF/FIT flow.
- `/tmp/spacemit-research/k1x-rproc.c:254-273,314-327,579-584,614-619`: DT controls
  entry, DDR remap, PM restart masks low16 bits and waits for a resource-table
  snapshot flag. The latter is **not** implemented by cold-start glue.
- `/home/arthur/src/spacemit-rs/plan.html`, sections “Boot, memory and host
  contracts” and “Rust design”: independent cores, explicit host/cache contract,
  generated PAC, conservative core0 readiness and contradictory DTB placements.
  Parent host evidence `contracts/linux-rpmi.md` additionally traces OpenSBI
  `fdt_hsm_rpmi.c:255-388` discovery/start requirements.

## Unsupported / unresolved

No controller MMIO initialization, RPMI service backend, RPMsg endpoint, DT
parser, power-domain control, clock/regulator operations, HSM start/stop, cache
maintenance implementation, critical-section backend, deep sleep, resume,
suspend, hibernation or DDR retention is supplied by this runtime. Other
components can implement transport/board hooks without duplicating startup.
Keep vendor core0 and disable unsupported mixed-image PM paths for initial
experiments. Standard WFI is not suspend support. N308 vector0 parks instead
of implementing the vendor resume contract; masked PM restart is unsupported. DTB placements (`0xc087c000`/`0xc0872000` versus
FIT/board `0x100d01000`), DT selection, cache-line/alias mappings, suspicious
core1 DT shared-memory offsets/lengths, host carveouts, physical ECLIC stack/
vector CSR behavior, timer/PLIC banks, loader cache maintenance and mailbox
IRQ ownership remain board/hardware acceptance blockers. No guessed shared
memory sizes or fake management successes hide them.
