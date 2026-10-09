# spacemit-rs

Allocator-free, `no_std`, Rust 2024 auxiliary-core runtime, Embassy HAL,
RPMsg/RPMI libraries and linked firmware for SpacemiT K1 N308 and K3 RT24.
Uses the generated [spacemit-pac](https://github.com/kyanitecomputer/spacemit-data)
through a Git dependency pinned to `522ef38f0aa8cb90608b0946174f5d746b34d11a`,
never handwritten MMIO register blocks. No sibling checkout is required.

**Implemented and software-verified, not hardware-validated. The customer's
physical Linux end-to-end goal remains blocked. All shipped images contain an
absent board contract and halt before peripheral MMIO, queue initialization or
readiness. Do not deploy the software FIT fixtures.**

## Delivered

| Component | Implemented scope |
| --- | --- |
| [PAC](https://github.com/kyanitecomputer/spacemit-data/blob/main/provenance/COVERAGE.md) | Complete available-source K1/K3 register corpus, including pinmux; deterministic generated types and distinct AP/RCPU/secure metadata |
| [Runtime](spacemit-rt/README.md) | Separate N308/RT24 startup, traps and hard-float context; independent hart1 image; cold-entry/linker checks |
| [HAL](embassy-spacemit/README.md) | Polling/async UART, GPIO/edge snapshots and async waits, K1/K3 pinmux subsets, PWM, watchdog, polling and IRQ-backed async I²C/SPI, owned clock/reset requests, controllers and native Embassy time/executor/mailbox |
| [IPC](spacemit-ipc/README.md) | Checked Linux-compatible legacy split rings, C-exact writable resource table, RPMsg NS/receive/reply |
| [RPMI](spacemit-rpmi/README.md) | Bounded volatile queues and native service wire behavior; physical services default unsupported |
| [Firmware](firmware/README.md) | Actual linked K1, K3 core1 and experimental core0; shared service-loop host simulator, real IRQ/mailbox callbacks and local critical sections |
| [Applications](https://github.com/kyanitecomputer/mcu-runtime/tree/spacemit-auxiliary/app-coprocessor/spacemit) | Standalone `mcu-runtime` package reusing the canonical entry and deployment gate; three independent debug/release images |
| [Tools](tools/README.md) | ELF entry/segments/resource and emitted trap-frame gates, reproducible unmodified-C Base oracle, non-deployable FIT structural tests, fail-closed input preflight |

The deployment direction is **vendor K3 core0 plus Rust core1**, not management
replacement. Native core0 is experimental, Base-only and **never writes
management-ready**. HSM, clock, voltage and power operations remain fail-closed.
K1's `rcpu-pwr-management-service`, suspend/resume and hibernation are unsupported;
no PM endpoint, success string or resource-table PM flag is fabricated. A reviewed
host configuration must disable/avoid those paths, not merely omit the endpoint.
Source-backed GPIO, family-specific pinmux subsets, PWM/watchdog, polling/async I²C/SPI
and per-peripheral clock/reset request drivers use explicit unsafe ownership
boundaries and standard embedded-hal traits. GPIO additionally implements async
edge/level waits; UART RX/TX implement embedded-io-async0.7 using dedicated local
IRQ handles. Cancellation/waker tests pass. UART TEMT flush uses timer-based
checks, not an invented dedicated IRQ. K3 preserves Schmitt/drive and QSPI-label
conflicts rather than guessing; raw drive writes need separate board approval.
I²C/SPI additionally implement embedded-hal-async with real operation-wide
deadlines, explicit IRQ handles and recovery-required partial cancellation.
SPI is conservative, one outstanding byte; final bus-idle checks use timer sleeps.
A full clock graph, broad DMA/CAN and board sensor/fan services remain outside
this subset. The expanded PAC now has154 added blocks,6,597
register views,13,497 reused/compressed field definitions and499
address/view instances. These are definition counts, not unique silicon words.
All 1,771 register-oriented corpus candidates are accounted, with exact source
gaps and uninstantiated portable GPU variants retained rather than guessed.
Prior corpus source/API reviews are retained. Fresh independent review of the
recent async HAL, callback/ownership paths and K3 pinmux subset found six defects;
all were fixed and both reviewers' targeted rechecks approved. See
[software-audit.md](docs/software-audit.md) for scope and emitted-code evidence,
not physical proof or a whole-project audit. Hardware testing is
deferred and is not a PAC generation/delivery prerequisite.

## Reproduce without hardware

Use Rust **1.98.1**, pinned in `rust-toolchain.toml`, and retain `Cargo.lock`.
The original 1.85 workspace claim was removed after HAL dependency compilation
failed on that version. Both hard-float targets are installed by the toolchain.
Self-contained Rust checks need only this checkout and Cargo dependencies:

```sh
cargo test --locked --workspace
bash embassy-spacemit/check.sh
bash spacemit-rt/tests/smoke.sh
bash tools/build-firmware.sh
```

Source check inputs for the full integration pipeline are external, not bundled
vendor firmware. Optionally set `SPACEMIT_DATA_SOURCE` to a data checkout to also
run its separate generation/provenance checks:

```sh
bash tools/check.sh /tmp/spacemit-research
# If mkimage/dtc are absent:
nix-shell -p ubootTools dtc --run 'python3 tools/test_tools.py'
```

See `tools/README.md` for individual commands. The HAL matrix passes250 unit
tests across no-chip/K1/K3-0/K3-1 plus21 compile-fail capability/lifetime runs (seven per chip),
strict Clippy, RV32/RV64 builds and eight rejection cases. The separate
`mcu-runtime/app-coprocessor/spacemit/check.sh` validates its application package
and six linked images without altering the existing ASPEED applications/locks. The matrix links debug and release
K1 RV32 and both K3 RV64 images, validates ELF entries, float ABI, all LOAD bounds,
C-exact 256-byte writable/aligned resource tables and absent physical contracts.
Artifacts: `target/integration/*.elf`, `*.readelf.txt`, `structural-test-*.itb`.
K1 entry `0x30800004` is a synthetic cold-link fixture, **not a selected board DT**.

The host simulator executes production Echo/volatile adapters with K1/K3 name
service, request/reply, backpressure and PM rejection; RPMI mapped queues compare
all seven exact C Base responses. Runtime QEMU checks generic RV64 data/BSS and
GPR/FPR/fcsr/trap return for harts0/1, not SpacemiT devices or N308 vendor CSRs.
These tests do not establish on-board Linux traffic or cache visibility.

## Physical inputs still required

Start with [docs/physical-contract.md](docs/physical-contract.md) and its
[template](docs/physical-contract.template.json). Source-derived K3 deb1 candidate
addresses are recorded separately from unresolved AP/remote/DA aliases, DTB
placement, cache attributes, inherited clocks, ownership, IRQ routing and exact
Linux/OpenSBI/U-Boot/PM configuration. Vendor RT24 fence-only cache stubs are **not**
a noncacheable/coherency proof. CPU fences alone cannot clean caches.

No matched vendor core0 ELF, deployable vendor FIT/DTB set or verified board
adapter was supplied. Production packaging therefore refuses; synthetic core0
is allowed only in explicitly marked structural tests. Physical boot, management,
reset/reload recovery and complete ESOS replacement are not claimed.

## Sources and plan

ESOS pin: `e0b8d955bdc84957da3b7bba8c89e35ee0d27c2b`. Supplied `k1x-rproc.c`,
`k3-rproc.c`, `spl-k3.c` and pinned research inputs are in
[docs/sources.toml](docs/sources.toml). [plan.html](plan.html) retains source
findings and future hardware milestones, with the implementation status updated.
The separate data generator pins chiptool
`4e232f0ac28f18f0901ae930dabf2b5b62e1a05f` and retains its validated lock.

## License

Original work: Apache-2.0 OR MIT. See [LICENSE](LICENSE), [LICENSE-APACHE](LICENSE-APACHE)
and [LICENSE-MIT](LICENSE-MIT). C oracle tools use original host-only harness/shims;
vendor C is verified and compiled externally, not redistributed here.
