# spacemit-rs

Rust firmware for the small helper cores in SpacemiT's RISC-V chips: the N308 in the K1 and
the RT24 in the K3. It has drivers on [Embassy](https://embassy.dev), and speaks the protocols
that Linux on the main cores uses to talk to such a core (RPMsg and RPMI).

> **Never ran on hardware.** It is tested on the host and in QEMU only. The images stop
> before they touch any device, because the facts about a real board are missing. Don't flash
> them.

## What is in here

| Crate | Holds |
|---|---|
| [`spacemit-rt`](spacemit-rt/README.md) | Startup and interrupt entry for both cores |
| [`embassy-spacemit`](embassy-spacemit/README.md) | Drivers: UART, GPIO, pin functions, PWM, watchdog, I2C, SPI, clocks and resets, timer, mailbox |
| [`spacemit-ipc`](spacemit-ipc/README.md) | RPMsg over the shared-memory rings of Linux |
| [`spacemit-rpmi`](spacemit-rpmi/README.md) | RPMI, the RISC-V platform management interface |
| [`firmware`](firmware/README.md) | The programs, and a simulator for the host |
| [`tools`](tools/README.md) | Checks of the built images |

On the K3 the plan is to run on core 1, next to the vendor's firmware on core 0, not to
replace it. Power management is left out on purpose, and requests for it are refused.

## Build and test

You need [rustup](https://rustup.rs), which installs the pinned toolchain. The registers come
from [spacemit-data](https://github.com/kyanitecomputer/spacemit-data) through Cargo.

```sh
cargo test --locked --workspace
bash embassy-spacemit/check.sh     # the drivers, for every chip
bash spacemit-rt/tests/smoke.sh    # startup code in QEMU
bash tools/build-firmware.sh       # the images, into target/integration/
```

## Running it on a board

That needs addresses, memory attributes and the Linux configuration of a specific board.
[docs/physical-contract.md](docs/physical-contract.md) lists them. If you have a K1 or K3 board
and can fill in some, please open an issue.

[docs/scope.md](docs/scope.md) says in detail what is implemented and how it was checked.

## Contributing

The [contributing guide](https://github.com/kyanitecomputer/.github/blob/main/CONTRIBUTING.md) applies to all Kyanite repositories.
Working with an LLM? [AGENTS.md](AGENTS.md) is written for it, and
[Using LLMs](https://github.com/kyanitecomputer/.github/blob/main/CONTRIBUTING.md#using-llms) has the
rules. Please report vulnerabilities [in private](https://github.com/kyanitecomputer/.github/blob/main/SECURITY.md).

## License

[Apache-2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT), at your option.
