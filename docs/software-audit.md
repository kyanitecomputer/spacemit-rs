# Software-only HAL and emitted-code audit

This audit covers the recent GPIO/UART/I2C/SPI async drivers, local ownership and
callback paths, K3 pinmux subset, and emitted runtime frames. It does not certify
physical mappings, IRQ delivery, coherency, electrical behavior or deployment.
All shipped firmware still has an absent `BOARD_CONTRACT` and fails closed.

## Independent review and fixes

Two fresh read-only reviewers examined the implementation accepted at
`24bf658514ade955912d6e17d1eb09e7082cd661`, using the pinned K1/K3 manuals,
ESOS drivers/headers and Rust trait/dependency contracts. Both initially blocked.
The parent verified the findings; one HAL writer applied these six corrections:

1. Retain I2C `CURSRC_FIX_BYPASS[17]` for both families in polling and async
   command synthesis, rather than retaining it only for K3 async.
2. Reject inherited Motorola SPI `TTELP[18]`, with or without `TTE`, before writes.
3. Reject nonempty address-zero I2C requests when inherited `GCD[21]` is clear,
   before bus access and without poisoning or silently altering policy.
4. Enable UART `RTOIE[4]` for receive waits so trailing bytes below the inherited
   FIFO threshold can wake a reader. Mask it with the other owned IRQ enables;
   the ISR still never consumes LSR/RBR/IIR.
5. Move timer wake/drop callbacks outside the time-driver state borrow. A bounded
   owned-waker queue retains capacity eight, earliest deadlines, pre-init alarms,
   compare-write rechecks and overflow wake-to-retry. Initialization publishes
   the clock before callbacks; nested schedules retain their compare setting.
6. Clone peripheral wakers before state borrows; take displaced/completed/cancelled
   wakers and destroy them afterward, including teardown and late IRQ paths.

The source/README also correct STRF[19]: FIFO test selection, not a reset request.
The K1 conservative direct-write alias remains; no hardware register facts or
package identities were changed.

Both original reviewers then independently rechecked the actual fixes and tests:
**OK**, no remaining findings in their fix blast radius. This is not a fresh
whole-project audit or an independent review of the parent-written binary checker.
Review workflow: `34418987-300c-4c12-bd51-8ea48ca86e5c`;
fix/recheck workflow: `353c5772-93d0-4eb5-ad39-42c07d6fd365`.
Final reviewer runs: `2c27d597-fe30-42c2-8aaf-fa93cd7d4931` (bus semantics),
`0847fab7-3347-478b-8a20-c59a01cf49ac` (callbacks/ownership/UART).

## Regression and delivery evidence

New tests ran against the unfixed implementation: policy/timeout/peripheral
callback regressions failed, and a real timer callback calling `Instant::now()`
caused a RefCell panic and destructor-during-unwind abort. The abort prevented a
complete red-run test count. The first green attempt exposed a no-chip test
utility configuration error; it was corrected before the final matrix.

Final software gates pass:

- **250 HAL unit cases**: 13 no-chip, 79 each for K1/K3-0/K3-1.
- **21 compile-fail runs**: seven per chip; warnings-denied Clippy, three release
  targets and eight invalid feature/target rejection gates.
- Safe Arc-backed Wake/destructor callbacks exercise replacement, readiness,
  cancellation, teardown, timer expiry/eviction/pre-init and nested scheduling.
- Full consumer and application gates: 210 source hashes, 117 source tests,
  PAC generation/freshness/access gates, runtime QEMU harts0/1, seven exact
  unmodified-C Base successes, 31 numeric bus encodings, all six firmware and
  six application debug/release ELF/resource/absent-contract checks and structural
  non-deployable FIT tests. Twelve packaging/tool tests pass.

These are executed software regressions, not strictly static analysis or physical
bus/IRQ proof. Numeric bus comparisons do not execute the vendor bus drivers.
The production Cargo.lock is byte-identical to the accepted parent; sibling data
and application source/locks are unchanged.

## Emitted-code inspection

`tools/audit-target.py` runs after linking and audits all six actual firmware
images. It checks 30 GPR and 32 FP save/restore pairs with native widths/offsets,
FCSR and mstatus ordering, N308 hardware stack swaps/PUSH CSRs, RT24 PC/cause
capture and Rust trap dispatch. It repeats strict ELF/ABI/absent-contract checks,
records SHA256 and rejects linked allocator/unwinder symbols. Tests corrupt
actual disassembled frames to reject missing saves, wrong FP widths and early
interrupt enabling. Both vendor ISA strings include A; emitted AMO/LR/SC are not
unsupported-extension defects. Release panic paths inspected here spin forever;
this is not proof that panics are unreachable or that interrupts are masked there.

Separate nonexecuted code-generation probes instantiate I2C/SPI future polls and
all four IRQ entry methods for each target. Their dependency identities match
production, apart from the scratch probe package. LLVM IR for the instantiated
bus polls contains 20 volatile i32 loads and 27 volatile i32 stores per chip, no
other volatile width. Sampled IRQ disassembly likewise uses native 32-bit MMIO
and emitted fences, distinct from ordinary pointer/waker loads on RV64. This is
bounded generated-code sampling, not exhaustive MMIO access or protocol proof.

Trap frames are **288 bytes on N308 / 576 bytes on RT24**. The 64KiB main stack
and N308 4KiB IRQ stack are reservations, not measured peak-use guarantees.
Largest observed immediate SP decrements are 2048 in debug and 1792/1664/1648
in release (K1/K3-1/K3-0). Multi-step prologues, call depth, indirect callbacks
and trap overhead mean those observations are not whole-program bounds. LLVM
stack-size-section-only probes did not yield stack-size metadata; none is claimed.
A board-specific callgraph/stack analysis and physical validation remain open.
