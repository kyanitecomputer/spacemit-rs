# Integrated auxiliary firmware

One implementation links three **independent**, allocator-free images.
The library's `entry` module supplies the application hooks on RISC-V with a
selected `board` feature; binaries only provide a panic handler calling
`spacemit_firmware::entry::halt()`. Downstream applications consume this library
without referencing or copying another repository's binary source.

Supported images:

| Feature | ISA/runtime | Services |
| --- | --- | --- |
| `k1-rcpu` | RV32IMAFC/N308 | RPMsg `rust-echo`, no PM endpoint |
| `k3-rcpu1` | RV64GC/RT24 hart1 | RPMsg `rust-echo`; direction is mixed vendor core0 |
| `k3-rcpu0-experimental` | RV64GC/RT24 hart0 | RPMsg echo and RPMI Base-only lab server, no management-ready |

**None is deployable as shipped.** `BOARD_CONTRACT` is zero, and initialization
validates it before taking peripherals, reading a DTB, touching MMIO, clearing
queues or writing readiness. Software fixtures cannot authorize that path.
There is no command that injects synthetic proof flags into deployment images.
The resource table is retained for ELF/ABI validation, not proof of host boot.

The retained actual initialization path uses runtime startup, one local-MIE
critical-section backend, generated PAC HAL ownership, inherited UART, native
Embassy alarm/controller setup and mailbox3 on K3 (board-selected user and IRQ).
K1's IRQ number must be explicitly reviewed, never inferred as DT+19. Trap hooks
route timer interrupts to the HAL and mailbox interrupts to bounded callbacks
which signal the Embassy task. N308 decoding uses EXCCODE bits11:0, excluding
saved MPIL/MPIE/MPP/MINHV state; RT24 removes only the standard interrupt bit.
The full saved mcause is preserved for assembly restoration. Host regressions
cover both encodings, not physical ECLIC delivery. Thread context drains/rearms deferred channels;
RPMsg notification IDs map to coalesced mailbox kicks retried every millisecond
when busy. The select waits on mailbox signal or an actual Embassy Timer future,
so queues and backpressure are serviced even without a fresh interrupt. WFI is
an executor idle hint, not suspend support. UART is polling, not async.

`Echo` copies one request across TX backpressure and never echoes `pwr_management`
or `$`. It advertises only `rust-echo`, never Linux's PM endpoint. Errors other
than NotReady/NoBuffer halt instead of spinning on malformed descriptors. The
core0 server uses four 4096-byte queues, 256-byte slots at the **deb1 candidate**
`0x100e00000`, initializes only under a stopped-peer contract, and polls at most
13 requests. `UnsupportedPlatform` advertises only Base; there are no fake HSM,
MSI, clock, voltage or power callbacks. Implementation ID `0xffffffff` is a lab
identity, not an assigned production ID or vendor ID0. Core0 never signals ready;
it cannot support a normal AP/OpenSBI management boot. Core1's readiness API is
reachable only after validated physical prerequisites and RPMI disabled on core1.

`io::NoncacheableIo` supplies checked volatile copies, aligned indivisible LE16
indices and compiler/CPU **full** publication barriers. RPMI uses the component's
volatile LE32 adapter and the same full barrier. Cache no-ops are legitimate
**only** under the explicitly unsafe requirement for proven noncacheable shared
mappings with separately compatible host maintenance. No source proves a board
mapping, and RT24 vendor fence-only hooks do not fill that gap. Cached firmware
needs real completed cache operations and isolation, not this adapter.

All runtime/transport objects and tasks use static/inline storage, no allocator.
The integration opts into a 64KiB main stack through the runtime linker seam;
this is a bounded budget, not measured silicon stack usage. N308 keeps its separate
4KiB IRQ stack. Resource objects are C-exact, 256-byte writable/aligned, within
vendor 16KiB reservations. External DTB hash/header/size checks avoid unresolved
embedded `.dtb_table` placements. Physical proof flags are attestations for a
separately reviewed adapter, not certification from passing structural checks.

```sh
cargo test --locked -p spacemit-firmware
cargo clippy --locked -p spacemit-firmware --lib --tests -- -D warnings
bash tools/build-firmware.sh
```

Host tests execute the same Echo loop and concrete volatile callbacks with
aligned host memory: K1/K3 NS, echo, retained copied request, PM-word rejection,
forged views/index alignment, missing contracts and structural address/clock/IRQ
rejections. Integrated RPMI queues compare seven exact regenerated C Base fixtures;
that test alone configures C identity0/version0.1 for comparison. These are software
request/response tests, **not Linux execution or physical cache emulation**.

Physical gates and source discrepancies: [../docs/physical-contract.md](../docs/physical-contract.md).
