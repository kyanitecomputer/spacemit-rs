# Software validation and packaging

No hardware, Linux boot, PM completion or cache emulation is claimed.
Run from the workspace root with the pinned ESOS/source cache available.
The PAC is fetched through Cargo's pinned Git dependency; a sibling data
checkout is not required. Optionally set `SPACEMIT_DATA_SOURCE` to a data
checkout to run its separate generation/provenance checks:

```sh
bash tools/check.sh /tmp/spacemit-research
```

Individual gates:

```sh
cargo test --locked --workspace
cargo clippy --locked -p spacemit-firmware --lib --tests -- -D warnings
bash embassy-spacemit/check.sh
bash spacemit-rt/tests/smoke.sh
python3 tools/check-c-oracle.py /tmp/spacemit-research/esos-full
python3 tools/check-async-bus-oracle.py /tmp/spacemit-research/esos-full
python3 spacemit-ipc/tests/generate_fixtures.py /tmp/spacemit-research/esos-full
bash tools/build-firmware.sh
python3 tools/audit-target.py
nix-shell -p ubootTools dtc --run 'python3 tools/test_tools.py'
# Expected FAILURE: missing board/cache/DA/host/PM inputs; no physical adapter.
python3 tools/preflight.py docs/physical-contract.template.json
```

`build-firmware.sh` links all three real integrations in debug/release and runs
warnings-denied target Clippy. Uses a synthetic K1 cold entry0x30800004, the
vendor K3 entries and a64KiB integration main-stack budget. `validate-elf.py`
checks ELF class/ISA/float ABI, executable cold entry, LOAD bounds and overlap,
separate aligned N308 vectors, actual hooks, C-exact resource bytes/writable
alignment, and the shipped absent board contract. Reports and copies are in
`target/integration/`; `.resource_table` is256 bytes, not an empty link probe.

`audit-target.py` disassembles all six linked images and checks actual GPR/FP
save/restore sets, native widths and stack offsets, FCSR/mstatus ordering,
N308 hardware swap/PUSH CSRs, RT24 cause/PC capture, and Rust trap dispatch.
It repeats the strict ELF/ABI/absent-contract gate, checks for linked allocator
or unwinder symbols, and records image SHA256 and the largest immediate SP
decrement. That decrement is **not** a whole-program stack bound: indirect
calls, combined call depth, dynamic allocations and asynchronous trap overhead
still need board-specific analysis. The fixed trap frames are288 bytes on N308
and576 bytes on RT24; the main-stack reservation is64KiB, not measured peak use.
Tests mutate emitted frames to reject missing GPR saves, incorrect FP access
widths and interrupt re-enabling. This is emitted-code evidence, not physical
boot/CSR behavior or an exhaustive instruction-set/MMIO-width audit.

`check-c-oracle.py` hashes the pinned librpmi headers/sources, rebuilds and executes
**unmodified** C Base/context/shmem transport with original host-only RT shims and
upstream test_common/test_log environment functions. Both test_base scenarios and
all seven fixtures must pass. Because upstream test_base can return zero after
failed/skipped assertions, the checker requires exactly the seven named
`Succeeded!` lines and rejects other diagnostics, including allocation failures.
Classifier regressions cover those exit-zero failures, missing/duplicate results
and skip/initialization diagnostics. No prebuilt `/tmp` executable is used. Sources are
compiled externally, not copied here. `c-oracle/fixtures.c` and RT shims are the
original supplied host harness; a coherent pthread/host fence is not physical
RT24 cache behavior. Non-Base RPMI tests are source-derived, not executed-C
service differentials. IPC fixtures compile actual pinned C layouts/initializers.

`check-async-bus-oracle.py` checks the exact SHA256 of two ESOS headers, extracts
compact numeric enums/macros into temporary files, then compiles those C facts
and the actual HAL Rust constants. It checks31 IRQ/status/command/threshold
encodings. Its unsigned host-only BIT shim avoids signed BIT31 shift UB while
preserving the32-bit numeric values. It does **not** compile or compare vendor
I2C/SPI driver behavior or prove IRQ routing, FIFO timing or physical buses.
Behavior/deadline/cancellation checks are HAL software models, including actual
Embassy timeout futures and native PAC counter reads against simulation RAM.

`test_tools.py` independently checks six integrated ELFs, corrupted-entry/table
rejection, missing physical inputs and production-packaging refusal. Explicit
structural FIT generation is reproduced twice byte-identically with
`SOURCE_DATE_EPOCH=0`, validates both payloads/hashes64-bit load/entry and SPL's
`rcpu0-fw`/`rcpu1-fw` dispatch names with a bounded FDT reader. Files are named
`structural-test-*.itb`, carry NON-DEPLOYABLE descriptions, omit unresolved board
DTBs and use synthetic native experimental core0 **only for software tests**.

```sh
nix-shell -p ubootTools dtc --run 'python3 tools/package-fit.py \
  --software-fixture --core0 target/integration/k3-0-experimental-release.elf \
  --core1 target/integration/k3-1-release.elf \
  --output target/integration/structural-only.itb'
```

Without `--software-fixture`, packaging always refuses. There is no deployment
packager or board-contract injector until real vendor core0, matched vendor
FIT/DTBs, reviewed physical mappings/cache hooks and host config are supplied.
Do not rename these fixtures into a deployment image. Future mixed packaging
must preserve the matched vendor core0 and board recipe; never treat native
Base-only core0 as management-ready. See
[physical-contract.md](../docs/physical-contract.md) for exact blockers.

Rust/toolchain and crate locks are retained; Nix shell tools use the locally
available nixpkgs, so external tool version/host environment are not globally
pinned. FIT byte reproducibility is established within the tested tool environment,
not promised across arbitrary mkimage/dtc versions.
