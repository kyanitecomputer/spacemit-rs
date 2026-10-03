# Native RPMI (source-tested, not silicon-validated)

Allocator-free `no_std`, Rust 2024, standalone (no HAL/PAC dependency). This implements the RPMI shared-memory contract, **not** RPMsg. It does not boot an AP hart, touch power/clock/reset registers, write a loader-ready flag, or replace ESOS PM policy. Unknown physical operations default to `NOTSUPP`, never success. Register-backed platform implementations belong outside this crate and must use the generated PAC, not handwritten register blocks.

## Integration API

The integration supplies `Platform` (hardware truth, resource enumeration, sequencing, interrupt delivery) and `CacheOps` (cache maintenance plus compiler/architecture fences). `MappedMemory` performs volatile byte payload and aligned indivisible u32 index accesses. Volatile is **not** coherency. Require cache-line isolation at slot boundaries on both processors, and valid cache operations for the selected physical address view.

This complete setup function is compilable; its caller must meet the mapping safety contract and stop the peer before initialization. It deliberately does **not** publish vendor readiness:

```rust
use spacemit_rpmi::{Identity, Server, platform::Platform, wire::Status};
use spacemit_rpmi::transport::{CacheOps, Layout, MappedMemory, Transport};

// SAFETY contract: region remains mapped/exclusively owned on this side for 'a;
// peer is stopped, pointer aligned, cache operations and physical view verified.
unsafe fn setup<'a, P: Platform, C: CacheOps>(
    region: *mut u8, mapped_size: usize, cache: C, platform: P,
    identity: Identity<'a>,
) -> Result<(Transport<MappedMemory<'a, C>>, Server<'a, P, 256>), Status> {
    let layout = Layout::new(256, 4096, 4096, mapped_size)?;
    let memory = unsafe { MappedMemory::new(region, mapped_size, cache)? };
    let mut transport = Transport::new(memory, layout)?;
    let server = Server::new(identity, platform)?;
    transport.initialize()?; // ONLY before the peer is running
    Ok((transport, server))
}
```

After mailbox wakeup (or deliberate polling), call `server.poll(&mut transport, 13)`. It dequeues at most that many requests and returns processed/ACK counts, ACK saturation, and any post-publication MSI error. On saturation, retain **both** objects and retry after the host drains ACKs; do not spin or replay side effects. A retained ACK is retried even with budget zero. A doorbell error means the ACK is already visible: do not re-execute the request. `platform_mut()` allows integration-owned event processing. There is no internal event worker or assumed timeout/reset policy. Actual mailbox IRQ/FIFO/ACK operations are outside this crate.

`process_request(identity, &mut platform, request_slot, response_slot)` also exposes native service processing for a caller-provided transport. Equal-size slots must be at least 64 bytes, and platform-info must fit. Normal requests generate an ACK with identical group/service/token and flags=2; posted requests execute without ACK; inbound ACK/notification/unknown message types are ignored on the request channel.

Identity is explicit: implementation ID/version and platform-info bytes come from the integration. Major/minor versions use high/low 16 bits. No assigned Rust implementation ID is invented, and production must not impersonate librpmi ID 0. Base spec/group version is the pinned C version 1.0. Platform-info is copied exactly; include a trailing NUL if your integration requires it. Base attributes report the configured privilege bit (4 for M-mode), with unsupported notification/MSI attribute flags cleared like C.

`Platform::group_available` defaults false. Only advertise groups for genuine implementations; mere discovery must not assert PM success. Clock/voltage/device-power setters are **high-level operations**: platform code must implement dependency/refcount/voltage/isolation/reset ordering itself, not simply forward to the vendor's lowest-level callback. HSM advertisement requires an M-mode context (`Identity::machine_mode = true`), real AP-hart status/list/start/stop operations and validated executable addresses. S-mode contexts neither advertise HSM nor dispatch its callbacks, matching the pinned C privilege restriction. Start/stop errors and pending states must reflect actual hardware transitions.

## Source-proven transport configuration

Pinned ESOS: `e0b8d955bdc84957da3b7bba8c89e35ee0d27c2b`.

- `components/librpmi/include/librpmi.h`: eight-byte header, status values 0 through -14, group IDs 1..15, normal/posted/ACK/notification types 0..3, DOORBELL bit 3, minimum slot 64.
- `lib/rpmi_transport_shmem.c`: LE header/payload/indices, power-of-two slots, each queue includes head at +0, tail at +slot, then data slots. Indices wrap modulo `(queue_size / slot_size) - 2`; one data slot is reserved to distinguish full from empty. Two-queue (`p2a_size=0`) and four-queue variants are supported. Full/empty queue operations return IO like C; corrupt indices return INVALID_STATE before a payload access. Queue sizes/total extent are bounded to the vendor u32 range.
- `lib/rpmi_shmem.c`: invalidate before shared reads; clean after writes. This crate also orders message completion before index publication and fences before doorbell callback. Cache hooks are caller-provided, not fake K3 implementations.
- `bsp/spacemit/drivers/rpmi/spacemit-rpmi.c`: DT supplies `shmem-base`, `shmem-size`, `slot-size`, `a2p-queue-size`, `p2a-queue-size`; mailbox callback wakes request/event processing; context is M-mode. Worker actually waits forever on a semaphore, despite its polling comment.
- `rpmi_interface.c` supplies environment allocation/time/write wrappers, not a second wire protocol. This crate replaces dynamic library allocations with inline slots and caller-owned memory; it does not reproduce RT-Thread scheduling or timing wrappers.
- `bsp/spacemit/platform/rt24/k3.dtsi`: 256-byte slots, 4096-byte queues, 16KiB region. Four queue offsets are 0, 0x1000, 0x2000, 0x3000. Each has 14 data slots / 13 usable; payload maximum 248 bytes.
- Concrete core-0 `deb1` DTS overrides region to **0x100e00000**; generic DTS uses **0x100800000**. Neither is universal. deb1 uses mailbox3 at 0xcac90c00, IRQ68, channel0. Physical mapping and interrupt setup remain board integration responsibilities.

Host comparison supplied by the read-only scout: public U-Boot DT `28805afe074715a0ede143d42999ea06bee58fbd` agrees with deb1's queue map. OpenSBI `742a8aec8662cb60c3ea49bec6dbbadd77ea833d` shmem driver normally correlates ACKs by token alone and defaults to 20ms TX/RX timeouts. With `NO_RX_TOKEN`, matching group/service/type is an additional alternative; the observed payload-copy path does not independently validate group/service. Firmware cannot know whether a caller timed out: it preserves tokens on late ACKs, never assumes token ordering, never resets live queues, and never replays an operation solely because its ACK was delayed. Host matching/expired-call handling is the host's responsibility. Deployed Linux/OpenSBI/U-Boot revision matching is still unproven.

The supplied `k3-rproc.c`/`spl-k3.c` loader path loads/wakes RT24 and waits for a readiness register. Its stop/reset/running stubs and logged timeout returning success are **not** bring-up proof. `k1x-rproc.c` and K1 PM are a separate RPMsg path; they are not RPMI transport variants.

## Native services and gap inventory

| Group | Native wire behavior | Physical/unsupported boundary |
|---|---|---|
| Base 1 | Version, ID, spec, platform-info, probe-group, attributes | Notification enable unsupported. Probe returns version zero for unavailable groups. |
| MSI 2 | Count/P2A index, name/preferred privilege, enable/state, 64-bit target/data | Platform maintains enable/pending/target, validates trusted target ranges, performs actual injection. `NO_P2A_MSI` preserves C's absent-doorbell sentinel. No arbitrary AP-address writes. |
| HSM 5 | Status, paginated noncontiguous hart IDs, start 64-bit address, stop | Platform performs real AP boot/state transitions. Default unavailable. Empty suspend-type enumeration; suspend-info invalid, hart-suspend unsupported. No AP boot claim. |
| Voltage 7 | Count, attributes/name/latency, discrete/linear-range paging, config, level | Platform truth and high-level regulator sequencing. No guessed IDs or PMIC access. |
| Clock 8 | Count, attributes/name/latency, discrete/linear paging, config, 64-bit rate and match mode | Platform truth and dependency sequencing. Vendor `k3-os0_clk.c` only changes globals: this is explicitly not physical success evidence. |
| Device power 9 | Count, name/latency, set/get state | Platform owns isolation/clock/reset dependencies; no dummy-domain success. |
| RTC 14 | Six u32 calendar words, alarm, enable/pending/clear | SpacemiT fork format, not Unix time. Platform validates calendar convention/ranges and performs PMIC access. |
| Power-key 15 | Pending/clear mask | SpacemiT fork; physical event handling stays with platform. |
| Reset 3, suspend 4, CPPC 6, performance 10, management 11, RAS 12, forwarding 13, reserved/vendor IDs | Explicit NOTSUPP, not advertised | No physical callbacks or fake success. Reset/suspend/hibernate/DDR retention are disabled. |

Fork details reproduced from `lib/rpmi_service_group_{rtc,pwrkey,voltage}.c`:

- RTC getters/pending/clear and power-key pending/clear require a dummy input u32. RTC alarm-enabled/pending return a **raw boolean at response word 0**, not status+boolean. Power-key pending returns a raw event mask in word 0 (`k3-os0_pwrkey.c` preserves the PMIC status byte), not a boolean. Callback errors become signed status words instead of copying uninitialized C output.
- Clock linear values are max/min/step (three u64 values), ignoring start as C does. Voltage linear entries are max/min/step u32 triplets; returned count counts ranges, not component words. Voltage discrete format flag is zero.
- Device-power set-state actually reads two words despite C's minimum-length table specifying four bytes: Rust requires eight bytes. Extra bytes are ignored like C. Config/state uses bit 0; clock rate-match uses low two bits, with value 3 rejected, and zero/all-ones rate/level rejected.

Deliberate safe deviations: unknown groups get NOTSUPP ACK instead of C's silent drop; truncated known arguments/oversized datalen/reserved flag bits get INVALID_PARAM; bad indices are rejected before memory access; full ACK queues retain one ACK rather than C's unbounded spin; discrete list exhaustion returns an empty page rather than underflowing an unsigned C loop; voltage zero-flag discrete lists work rather than inheriting C's `flags & 0` bug; linear voltage bounds/overflow are checked. Only LE shared memory is supported because C explicitly sets `is_be=false`. No BE/UART/custom transport compatibility is claimed.

## Validation

`tests/fixtures/base.jsonl` contains all seven exact request→ACK fixtures generated by compiling/executing unmodified pinned C Base/context/shared-memory transport with parent-supplied host-only RT/cache shims. SHA-256: `ee8aeb46475d6e20f5fecb59453b626b1bfd4fda4144f03efd10ba821656c0bd`. Test-only C identity/version is configured for byte comparison, not used as a native deployment identity. Original harness location during this run: `/tmp/spacemit-research/c-oracle-shims/fixtures.c`; parent C scenarios passed in `c-oracle-build/test_base.log`. Non-Base fixtures are source-derived, not claimed as executed C differentials.

Host behavioral tests cover signed statuses, malformed payloads, discovery, callback errors, rate/range paging, HSM cold-init payloads, RTC fork booleans/power-key raw masks, MSI address rejection, all queue offsets/wrap/full/empty, corrupt indices, cache ordering, 10,000 FIFO model operations, saturation without side-effect replay, arbitrary tokens/late ACKs, notification failure and a concrete volatile mapped-memory round trip.

Run:

```text
cargo test -p spacemit-rpmi
cargo clippy -p spacemit-rpmi --all-targets -- -D warnings
cargo build -p spacemit-rpmi --release --target riscv32imafc-unknown-none-elf
cargo build -p spacemit-rpmi --release --target riscv64gc-unknown-none-elf
```

These prove host behavior and target code compilation only. Still required: matched deployed host DT/config/transactions, silicon cache/address-view/mailbox tests, genuine AP hart start/stop, regulator/resource ID maps, board PM sequencing, MSI delivery, and boot logs. Do not emit vendor readiness based solely on Base protocol availability.
