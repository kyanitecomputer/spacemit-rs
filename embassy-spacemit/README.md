# embassy-spacemit

`no_std`, allocator-free auxiliary-core HAL consuming the **generated**
`spacemit-pac` through the workspace's pinned Git dependency. Edition 2024. It is a source-backed foundation, **not tested on
silicon** and not a complete Linux management/PM replacement. Host tests execute
state/arithmetic and an actual `embassy_time::Timer` future against a deterministic
clock; firmware builds compile the typed PAC accesses, without exercising MMIO.

## Feature/target contract

Use `--no-default-features` and exactly one chip:

| Feature | Rust target | Native Embassy tick | Controller |
| --- | --- | --- | --- |
| `k1-rcpu` | `riscv32imafc-unknown-none-elf` | 131072 Hz | N308 ECLIC |
| `k3-rcpu0` | `riscv64gc-unknown-none-elf` | 24 MHz | RT24 PLIC, hart 0 bank |
| `k3-rcpu1` | `riscv64gc-unknown-none-elf` | 24 MHz | RT24 PLIC, hart 1 bank |

`time-driver` installs the unique global Embassy time symbols. `executor` installs
`__pender` and uses Embassy's raw executor, without the upstream RV32-only platform
backend. Do not enable another Embassy time driver or platform executor. The
crate inherits the integrated workspace Rust 1.98.1 requirement and pin.
The former whole-project Rust 1.85 claim was removed after HAL dependency failure. Neither time-driver nor firmware tests enable `std`;
`critical-section/std` is dev-only. Shared wire formats are owned by IPC/RPMI,
not copied into this HAL (no bespoke register blocks or shared structs).

## Board/runtime integration sequence

1. Startup establishes machine mode, stack/BSS, the selected primary `mhartid`,
   trap routing and the required cache/MMIO mappings. Do not park K3 hart 1 as a
   secondary SMP hart. Implement local-interrupt critical sections that restore
   the previous MIE state; the HAL deliberately does not install a competing
   implementation. Keep global IRQs disabled during setup.
2. Reserve each instance used against Linux **and the other independent image**.
   `unsafe { Peripherals::take() }` is a one-time, non-clone ownership boundary;
   it writes no MMIO. Discard unused tokens. This only enforces ownership inside
   one image, not a global hardware mutex. Board assumptions are its safety
   contract, not guessed by the HAL.
3. `Uart::inherited(p.uart0)` preserves the loader baud/FIFO setup. Use
   `try_write`, `try_read`, `write_byte(byte, attempts)`, `flush(attempts)` for
   diagnosis. These are **polling**, not async. Optional
   `unsafe uart.configure_8n1_idle(actual_input_hz, baud)` requires the board to
   establish idle/no concurrent ISR. The reviewed PAC lacks a USR busy accessor.
   This changes the UART divisor/format/IER, never clock gates/rates/reset/pins.
   Final IER=0x40 retains the vendor UART-enable bit while disabling IRQs; zero
   would disable polling too. Reads/writes/flush retain a single LSR error
   snapshot; read/write DLAB aliasing is rejected.
4. `timer::init(p.timer)` installs the native time driver; it does not reset the
   counter or change the timer source. N308 stopped/auto-clear mode is rejected
   explicitly rather than repaired by changing an unowned clock. Confirm the
   inherited frequency on the selected board (N308 131072 Hz, RT24 24 MHz).
   `now()` before init returns zero without accessing MMIO; pre-init scheduled
   wakers are retained and serviced at init. Scheduling `Timer` after init is the
   recommended order. Timer IRQs must remain disabled until init completes.
5. `controllers::InterruptController::init(p.interrupts)` configures only the
   owning controller. N308 discovers its region using vendor CSRs with the
   source fallback addresses. INFO bounds both interrupt count and control width;
   the public window is additionally limited to the generated enum 0..68.
   Call `enable_timer()` for ECLIC IRQ 7 (non-vectored, level triggered). Map actual
   board ECLIC IRQs explicitly using `enable_level(irq, level)`; do not guess a
   DT +19 conversion. RT24 uses generated hart-banked bases directly; call
   `enable(source, confirmed_priority)` for the selected mailbox source. Runtime
   enables the local MTIE/MEIE bits as appropriate, then restores/enables MIE.
6. Runtime's machine-timer hook (RT24) / non-vector IRQ7 hook (N308) calls
   **`timer::on_interrupt()`**. The driver wakes expired tasks, programs the
   earliest absolute deadline and rechecks time after each compare write to
   close an expired-during-programming race. The bounded eight-waker queue moves
   expired/evicted wakers out before invoking callbacks; nested `now()` or alarm
   scheduling does not borrow an already-borrowed state. An empty queue programs `u64::MAX`.
   Never clear ECLIC pending for this level timer source. Runtime owns
   mtvec/mtvt/mtvt2 and exception handling, not this crate.
7. K1: `Mailbox::new(p.mailbox)` (no per-channel enable register in this view).
   K3: `Mailbox::new(p.mailboxN, board_rcpu_communicate)`; true chooses local
   user 0 / peer 1, false local 1 / peer 0, matching the vendor macro. K3's
   `enable_receive(Channel)` enables RX only. Inherited K3 thresholds must allow
   one token; no threshold writes are made. The approved PAC uses manual
   +0x180+0x10*user despite the vendor accidental C ABI stride.
8. Route mailbox IRQ to `mailbox.on_interrupt(|channel| irq_safe_signal(channel))`
   under exclusive ownership (e.g. a runtime CS Mutex). RT24 external trap can
   use `controller.on_external_interrupt(budget, |source| ...)`; returns false
   to mask an unhandled reviewed source before completion. Callbacks must be
   bounded, IRQ-safe, and not reenter the same driver/CS RefCell. Claim is read
   exactly once and completed by a direct write. Unknown out-of-window source
   claims are completed without guessed MMIO masks; investigate that condition.
   Mailbox handler drains at most 32 tokens total per entry. Queue processing
   occurs in thread context, never inside the callback. If `report.deferred`
   is nonzero, affected RX sources are masked: repeatedly call
   `service_deferred(channel, callback)` in thread context until it returns true
   (bounded 32 pops/call) and rearms that source. Don't ignore deferred work.
9. Publish/clean shared memory before `try_notify(channel)`. HAL fences order
   MMIO, **not cache maintenance**. K1 returns Busy until a real ACK is serviced;
   it clears stale ACK pending before a new owned send, delivers RX callback,
   clears RX and then sends bit+4 ACK. Board/transport must quiesce old transactions
   when taking ownership; delayed pre-handoff ACKs have no generation tag. K3
   returns Busy on full FIFO and otherwise sends vendor `'c'`. It never claims
   FIFO space means peer request completion. Notifications are coalescible
   "inspect shared queue" hints, not payload transport.
10. Put `executor::Executor::take()` in static storage (e.g. StaticCell), and call
    `run(|spawner| ...)` with local IRQs enabled. Only its owning hart/thread may
    poll. Pender marks pending work and never polls recursively. The idle loop
    checks/consumes pending work and WFI **inside** the runtime's local interrupt
    mask; RISC-V WFI must resume for locally enabled pending IRQs even with MIE
    masked, then restoring MIE services them. No other-hart producers/SMP; a
    cross-hart wake needs an IPI and is unsupported. WFI is not system suspend.

The runtime/IPC layer still owns the K3 loader-ready write, resource table,
Linux RPMI/RPMsg negotiation and shared-memory coherency. This HAL never signals
management success, modifies Linux clock gates, invents rates, or substitutes
success for unsupported PM operations.

## Owned GPIO and family-specific pinmux

`gpio::Gpio::new` reserves the generated sparse AP GPIO controller through an
unsafe, explicit board mapping/ownership boundary. It never treats an AP address
as an automatic RCPU translation. K3 `new_rcpu` separately supports the two
R-GPIO banks and validates the 36 implemented pins. `input`/`output` return
exclusive borrowed embedded-hal 1.0 pins; output state is retained in software,
not inferred from observed input voltage. No duplicate or cross-hart handles.
Output setup follows vendor direction-then-value order and is **not** advertised
as glitch-free. Set/clear commands are direct native masks covering all 32 bits.

`set_edges` preserves unrelated RCPU mask bits, clears only the selected stale
edge and leaves interrupt-controller routing to the board. `take_pending` is a
bounded snapshot/acknowledgement, not an unbounded ISR drain. Sources are ESOS
`drivers/gpio/spacemit-gpio.c`, K1 chapter16 and K3 peripherals/GPIO; no raw MMIO
layouts are copied.

K1 `pinmux::PinmuxPin` reserves one generated named MFPR accessor, including
sparse GPIO127/PMIC words. It validates raw alternate-function, split drive and
Schmitt encodings, preserves reserved and unrequested wake fields, and requires
board-established wake applicability. No uniform reset, milliamp value or pin
function assignment is invented. K3 does not inherit the K1 MFPR encoding;
its selected `pinmux` module uses153 SDK-backed native32 words with the
K3 mux/pull encoding. The official PDF independently confirms their sparse
locations. QSPI words0x244/0x248 have neutral names because manual/SDK labels
conflict. Schmitt[9:8] overlaps DRIVE[12:9]; there is no independent Schmitt
setter. Writing raw drive requires separate unsafe board approval of those
shared bits. Strong-pull/slew bits and unrequested wake fields are preserved.
The SDK's0x250 DT aperture does not prove the last0x268 word reachable.
Sources: K1 pinout chapter3 and pinned K3 `platform/rt24/k3-pinctrl.h`,
`k3.dtsi`, native32 `pinctrl-single.c`, official K3 V1.13 pages68-70.

## IRQ-backed async GPIO and UART

`unsafe gpio.into_async(&mut gpio::IrqState)` returns separate `AsyncGpio`
and `GpioIrq` handles, borrowing caller-owned storage exclusively. An input
implements all five embedded-hal-async `digital::Wait` methods. Levels already
matching return immediately; edge waits require a new event after the initial
clear/arm sequence. Register waker, clear stale status, arm and recheck happen
under the same local critical section as the ISR. The ISR latches completion,
acknowledges/masks only the selected pin and wakes outside the state borrow;
a pulse that returns to its previous level before the task runs is not lost.
Cancellation disarms/acknowledges that pin and releases its waker. One input wait
per exclusively owned controller is supported, not simultaneous per-pin tasks.

`unsafe uart.into_async(&mut UartIrqState)` returns `AsyncUart` and `UartIrq`.
It requires inherited IER=0x40/UUE and DLAB clear, rejecting other IRQ/DMA modes
without changing clock, divisor, FIFO or pinmux. `embedded-io-async0.7` Read/Write
return one byte per call: pending futures consume/send nothing and cancellation
disables their IRQs. `read_exact`/`write_all` use the trait defaults and can have
partial progress. Reads enable RX/line and receiver-timeout (RTOIE[4]) IRQs so
bytes below the inherited FIFO threshold can wake a waiting reader. The ISR
**never reads LSR/RBR/IIR**; it masks RX/TX/line/timeout IRQs and wakes the task,
preserving destructive error snapshots and FIFO bytes.
Tasks enable then recheck readiness under the ISR lock; spurious wakes rearm.
UART-enable bit6 is retained. No DMA, hidden FIFO reset or continuous IRQ drain.

TEMT is not THRE. There is no proven TEMT-specific interrupt, so async `flush`
uses50µs Embassy Timer sleeps between TEMT/error snapshots rather than spinning
or creating a THRE interrupt storm. It needs a working Embassy time driver;
that interval is not a fabricated baud timeout. Pending waits have no built-in
wall-clock deadline. Callers can race them against a real timer and drop on
expiry. GPIO waits and single-call UART reads/writes are cancellation-safe.

These APIs do **not** install ISR globals or choose ECLIC/PLIC source numbers.
The board must route each dedicated IRQ to its handle **on the same hart**,
service it before controller completion and keep local critical sections valid.
Handles are not Clone/Send/Sync; state cannot be bound twice while a pair is
alive. Incoming wakers are cloned before state borrows; displaced/completed
wakers are destroyed outside borrows in GPIO/UART/I2C/SPI, including cancellation
and teardown. Drop cancels outstanding local state; late IRQs cannot dereference
a dropped driver's registers. Async tests exercise latched pulses, waker
replacement, enable/recheck races, spurious IRQs, cancellation, line errors,
backpressure and public traits against scripted models/RAM, not physical buses.
I²C/SPI retain polling APIs and additionally provide the IRQ-backed bus APIs below.

## Inherited-clock PWM and watchdog

`pwm::Pwm` consumes a board-mapped channel and a confirmed inherited input rate.
Its checked u128 arithmetic produces a six-bit prescaler and ten-bit period/duty,
preserves shutdown/counter policy, and implements embedded-hal `SetDutyCycle`.
Full-duty support is an explicit board capability: an unrepresentable full duty
without FD fails rather than silently shortening the period. Clock gating and
safe output handover stay with the owning board adapter; programming itself is
not advertised as an enable/disable command. Source: K1 chapter14, K3 PWM and
ESOS `drivers/pwm/pwm-pxa.c` equations.

`watchdog::Watchdog` uses the documented 16-bit match field, protected BABA/EB10
sequence for every write, direct W0C status clearing and bounded double-read
counter sampling. Interrupt mode is explicit; reset mode additionally requires
an unsafe board-confirmed reset-route/policy boundary. No global reset/PM words,
clock gates or general timer channels are changed. Stop/enable requests do not
claim synchronous completion of the documented clock-domain synchronizers.
Sources: K1 top-system and K3 timer/watchdog, plus ESOS watchdog writes. The
inherited watchdog rate is supplied, not assumed to be the vendor's 256 Hz.

## Bounded polling I2C and SPI

`i2c::I2c::inherited` adopts a board-confirmed idle standard/fast-mode byte
master, preserving its source-established timing/divider configuration and
CURSRC_FIX_BYPASS[17] policy on both families. Nonempty address-zero requests
require inherited GCD[21] set and otherwise fail before bus access; empty
transaction lists remain no-ops. Neither API silently enables general calls. It
implements embedded-hal seven-bit transactions, merges consecutive same-direction
operations, uses repeated START on direction changes and NAK on the final read
of a group. STOP completion and bus release must be observed. One operation-wide
register-read budget bounds every poll. Native command/status aliases use direct
writes, not command-register RMW. FIFO/DMA/high-speed modes, ten-bit addresses,
empty individual operations/address-only probes and automatic bus recovery are
explicitly unsupported. Arbitration/active errors poison the driver until the
board quiesces/recreates it; no forced STOP into another master's bus or replay.

`spi::Spi` implements embedded-hal `SpiBus<u8>` for an inherited unpacked
Motorola master; TTELP[18], forbidden for Motorola, is rejected before writes.
Each transmitted word drains exactly one RX word using native
32-bit FIFO accesses; unequal transfers pad with zero and discard unmatched RX.
A shared bounded budget also covers final busy/TX-empty flush. Packed/extended/
endian FIFO, DMA, slave, network, RX-only and IRQ operation are rejected rather
than guessed. Mode/rate and external chip-select remain board responsibilities;
this is not `SpiDevice`. Stale FIFO data and status errors cannot become success;
active failures require board recovery before reuse.

Sources: ESOS `drivers/i2c/i2c-k1.{c,h}` and `drivers/spi/k1x_spi.{c,h}` plus both
manuals' typed I2C/SPI layouts. Deterministic scripted-status tests compare command
sequence, repeated START, final NAK/STOP, arbitration/backpressure and finite poll
budgets. They are protocol software models, not physical bus validation or
executed-C differentials. These original APIs remain polling.

## IRQ-backed async I2C and SPI

`unsafe i2c.into_async(&mut i2c::IrqState, timeout)` returns `AsyncI2c` and
`I2cIrq`; the equivalent SPI method returns `AsyncSpi` and `SpiIrq`. `timeout`
is a positive `embassy_time::Duration`, not the polling constructor's read budget
(which is unused by async operations). They implement `embedded-hal-async`
seven-bit `I2c` and eight-bit `SpiBus`. Both use caller-owned exclusive storage,
local-only handles, a working Embassy time driver and explicit same-hart board
IRQ dispatch. They install no globals and infer no controller source number.
Configure/reserve the bus and mask its board IRQ before adopting/installing the
pair; then route its dedicated IRQ to `irq.on_interrupt()` before completion.

I2C keeps same-direction grouping, repeated START, final read-group NAK and
observed STOP. ITE/IRF IRQs correspond to completed bytes including ACK. The ISR
latches ACK/error/STOP snapshots before W1C, masks IRQs without replaying TB/START,
and wakes outside the borrow; only tasks read/write IDBR. ICR master-stop IRQ
bit25 is distinct from detection bit26. Stale transmit-empty/NAK indications in
receive mode cannot satisfy the next transmit wait. Errors are rechecked before
a new byte, including after an inter-byte cooperative yield. FIFO/DMA/high-speed,
ten-bit addresses and empty individual operations remain unsupported.

SPI deliberately permits **one outstanding byte**, not a pipelined FIFO driver.
It programs only TFT/RFT to zero while idle, so even a single RX tail reaches the
IRQ threshold; no hardware timeout or DMA is needed. K1's mixed FIFO word uses
its direct write alias with STRF[19] FIFO test selection disabled, not `.modify()`.
Each TX still drains exactly one RX, with zero padding/discard for unequal
transfers. The ISR reads status and retains errors before W1C but never reads
FIFO data or user buffers. SSINTEN RIM/TIM have inverted polarity: idle/cancel
writes0x30, not zero; receive-overrun and bit-count-error IRQs are enabled while
waiting. Mode/rate/CS remain board-owned. No packing, slave, network or DMA mode
is added. Polling adoption also accepts the documented RIM/TIM mask settings;
its dedicated board IRQ must remain masked.

One absolute wall-clock deadline covers the **entire operation**, including
final STOP/bus release or SPI flush. Deadline arithmetic is checked, and new
commands/FIFO writes check expiry before committing more progress. Tasks yield
between bytes; ISRs take one bounded snapshot/mask/ack. There is no proven extra
I2C bus-release or SPI BSY-deassertion IRQ: after byte/STOP completion these final
checks sleep50µs on Embassy time, with the same deadline still in force. TFS is
not used as an idle interrupt, preventing a level storm.

These bus operations are **not cancellation-safe transactions**. Bytes may
already be on the wire and earlier read/in-place elements may be updated. After
any started operation is dropped, times out or fails, `recovery_required()` is
true and subsequent work fails `RecoveryRequired`. Timeout explicitly masks and
poisons before returning, even if its completed future has not yet been dropped.
No forced STOP after arbitration loss, replay, FIFO drain/reset or automatic CS
handover is attempted. Board must quiesce/recover and rebuild the driver. An
unpolled future or an expired pre-start deadline transfers nothing.

Models exercise IRQ-before/recheck races, coalesced STOP/data, waker replacement,
spurious/late IRQs, partial progress, short tails and real Embassy deadlines.
Safe Arc-backed Wake/drop callbacks reenter IRQ service and timer scheduling to
check replacement, readiness/error, cancellation, teardown, expiry, overflow,
pre-init servicing and compare-race behavior.
Deadline tests substitute RAM for the native counter but use the real timer
queue/IRQ hook; generated RT24 mtime stays read-only. The separate
`tools/check-async-bus-oracle.py` compiles31 pinned C/Rust numeric encodings with
an unsigned host BIT shim. This is **not** an executed vendor-driver differential
or physical IRQ/bus proof. No fresh independent review is claimed for this
parent-written increment.

## Owned clock/reset request words

`clock::ClockGate` reserves one generated ordinary RW gate/reset word. Its sealed
`GateWord` capability accepts only reviewed K1/K3 per-peripheral types; raw words
and self-clearing PMU request layouts cannot enter the RMW API. Explicit APB,
functional-clock and reset requests preserve selectors/dividers/reserved bits.
No PLL/rate/parent, global reset or PM vote is changed. The board owns all consumers,
sequencing, quiescence and source-confirmed settling; register readback is not
proof of propagated downstream clock/reset state. Secure/global layouts are not
silently included. RAM and compile-fail probes test that boundary, not silicon.

## Vendor comparison / access semantics

Baseline: ESOS `e0b8d955bdc84957da3b7bba8c89e35ee0d27c2b`, inspected at
`/tmp/spacemit-research/esos-full`; loader references `k3-rproc.c`, `spl-k3.c`,
`k1x-rproc.c` and sibling `plan.html` establish separate image/core contracts.

* `bsp/spacemit/drivers/uart/pxa_uart.c`: 32-bit spaced aliases, DLAB divisor
  access and low/high 8-bit writes; `pxa_uart.h` defines UART_IER_UUE=0x40,
  which is retained for polling after explicit configuration. C changes clock
  rate, whereas this HAL only uses a confirmed inherited rate. LSR/RBR/IIR reads can clear status/pop data;
  no debug read or generic RMW on destructive registers. FCR is not modified by
  inherited initialization. Bound diagnostic attempts instead of silent drops.
* `mailbox/k1x-mailbox.c` / `k1x_mailbox.h`: four RX bits and ACK at +4,
  status zero-write before read, ACK first then RX callback/clear/ACK.
  W1C ICR and W1S ISRW are direct masks, never read/replayed.
* `mailbox/k3-mailbox.c` / `k3_mailbox.h`: four FIFOs, user-specific masks,
  constant `'c'` kick and coalesced callback. C's unbounded drain and RMW of
  clear/set commands are intentionally not reproduced. FIFO reads pop; status
  clear and enable set/clear are direct writes. No blocking/not-full completion
  masquerading as a request ACK. Manual threshold stride +0x10 conflicts with
  C's accidental struct/unsigned-long RV64 ABI (+0x20): nonblocking path avoids
  all threshold accesses, as vendor nonblocking TX does.
* `libcpu/risc-v/spacemit/rt24/{clint.h,riscv-plic.h}` and timer source:
  **0x08000000 per-hart controller bank stride**, 24 MHz. The PAC already includes
  the selected bank (core1 timer base 0xec000000 / PLIC 0xe8000000), not generic
  CLINT/PLIC context strides. Native RV64 timer transactions. PLIC pending is
  never written: C's clear helper omits hart banking and is not trusted.
* N308 `riscv-system-init.c`, `spacemit_sdk_soc.h:198`, NMSIS
  `core_feature_{timer,eclic}.h` / `riscv_encoding.h`: CSR-discovered ECLIC/timer,
  native **32768*4 = 131072 Hz**, not RT24's 24 MHz; ECLIC information-driven
  levels and non-vector IRQ7. RV32 reads high/low/high with full retry on rollover;
  compare writes low=max, high, low, matching NMSIS. No guessed AP global map.
  Timer auto-clear/counter-stop inherited modes fail explicitly.

## Validation and limits

Run `bash embassy-spacemit/check.sh`: rustfmt, no-chip host tests (including actual
Embassy Timer future wake), each chip's host state/PAC storage tests, Clippy with
warnings denied for all four selections, three release cross-builds, and eight
negative feature/architecture gates. Tests include sparse GPIO banks,
full-width direct commands, IRQ-mask
preservation, R-GPIO bounds MFPR encoding/applicability, checked PWM/watchdog arithmetic, serial command
models, IRQ-backed async cancellation/wakeup/public-trait checks, K3 pinmux
conflict boundaries, real bus-deadline wake/cancel checks, clock-word preservation
and seven compile-fail doctests per selected chip (21 runs overall). No device MMIO is executed in host tests; UART tests use aligned ordinary
storage and are not a DLAB/FIFO hardware model. Reviewed
code uses typed generated PAC methods exclusively; no raw volatile accesses,
register layout copies, tock-registers blocks, or placeholder peripheral APIs.
Builds here are HAL **libraries**, not linked/booted firmware. No silicon, UART
output, timer frequency, IRQ numbering, FIFO reassertion, WFI behavior, coherency,
Linux traffic, reset/reload, suspend or management replacement is validated.
The runtime must handle those integration/hardware gates before any bring-up claim.
