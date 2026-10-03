# spacemit-rs

Planned async Rust HAL and Embassy support for SpacemiT's auxiliary
real-time cores, following Kyanite's register data / generated PAC / HAL /
application split.

**Status: planning only. No HAL, firmware, or hardware support is implemented.**

## Targets

| SoC | Auxiliary core | Planned Rust target |
| --- | --- | --- |
| K1 | Nuclei N308, RV32IMAFC | `riscv32imafc-unknown-none-elf` |
| K3 | RT24 core 0 and core 1, RV64GC | `riscv64gc-unknown-none-elf` |

These are not ports for the X60/X100 application CPUs or A100 AI cores.
Target choices follow the vendor build flags and still require bring-up
validation.

## Plan

Open [plan.html](plan.html) for the implementation plan, source-level findings,
reference links, milestones, acceptance criteria, and unresolved hardware
contracts. Pinned research inputs are recorded in
[docs/sources.toml](docs/sources.toml).

Recommended first milestone: K3 core 1 UART and Embassy timer bring-up,
retaining vendor ESOS on core 0. Preserve the SPL readiness handshake on
**both** cores. K1 needs a separate Nuclei ECLIC runtime backend.

## Register data and automation

The proposed architecture is:

```text
spacemit-data → generated spacemit-pac → embassy-spacemit → mcu-runtime
```

A separate `spacemit-data` repository, not created yet, will own reviewed
chiptool YAML, per-core chip descriptions, provenance, corrections and PAC
generation using Kyanite's chiptool fork. This repository will own the
handwritten runtime/HAL, board-specific smoke firmware and packaging tools.
Do not duplicate generated register definitions with handwritten MMIO blocks.

Official [K1](https://cdn-resource.spacemit.com/file/chip/K1/K1_datasheet_en.pdf)
and [K3](https://cdn-resource.spacemit.com/file/chip/K3/k3_datasheet_en.pdf)
datasheets are available, along with register-level
[K1](https://cdn-resource.spacemit.com/file/chip/K1/K1_User_Manual_en.pdf) and
[K3](https://cdn-resource.spacemit.com/file/chip/K3/k3_um_en.pdf) user manuals.
Their official Markdown register tables are a better import source than PDF
extraction. The plan records pinned chapters, versions and document hashes.

A temporary feasibility probe recovered 89 field tables and 548 field rows
from four chapters, rejecting three malformed mailbox rows. Two K3 UART
registers were converted to chiptool IR, validated, generated twice with
identical output, and host-compiled as a `no_std` Rust block. This is not a
complete importer, target build or hardware validation. Conflicting address
views, aliases, W1C/read-clear semantics and document redistribution rights
still need review before publishing register data.

No Cargo manifests or register definitions are checked in here yet. Start
narrow register-data/generator work in parallel with board, loader, memory
and interrupt-contract validation. Production applications consume the HAL
from `mcu-runtime`; an Embassy demo is not an ESOS management replacement.

## License

Original work is dual-licensed under Apache-2.0 OR MIT. Any future imported
vendor code retains its original license and attribution. See
[LICENSE](LICENSE), [LICENSE-APACHE](LICENSE-APACHE), and
[LICENSE-MIT](LICENSE-MIT).

See Kyanite's org-wide [contributing guide](https://github.com/kyanitecomputer/.github/blob/main/CONTRIBUTING.md)
and [security policy](https://github.com/kyanitecomputer/.github/blob/main/SECURITY.md).
