# spacemit-rs

Planned async Rust HAL and Embassy support for SpacemiT's auxiliary
real-time cores, following the Kyanite `aspeed-rs` library / `mcu-runtime`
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

The proposed implementation keeps `embassy-spacemit` as a library and
places board-specific smoke firmware and packaging tools in this repository.
Production management applications should consume the HAL from
`mcu-runtime`. Do not treat an Embassy demo as an ESOS power-management
replacement.

No Cargo manifests or guessed register definitions are checked in yet.
The first implementation milestone establishes the board, loader, memory,
and interrupt contracts before creating those crates.

## License

Original work is dual-licensed under Apache-2.0 OR MIT. Any future imported
vendor code retains its original license and attribution. See
[LICENSE](LICENSE), [LICENSE-APACHE](LICENSE-APACHE), and
[LICENSE-MIT](LICENSE-MIT).

See Kyanite's org-wide [contributing guide](https://github.com/kyanitecomputer/.github/blob/main/CONTRIBUTING.md)
and [security policy](https://github.com/kyanitecomputer/.github/blob/main/SECURITY.md).
