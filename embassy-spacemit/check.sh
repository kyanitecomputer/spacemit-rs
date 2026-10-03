#!/usr/bin/env bash
# Run from any directory. No MMIO/hardware tests; firmware library builds only.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo fmt -p embassy-spacemit -- --check
cargo test -p embassy-spacemit --no-default-features --features executor
cargo clippy -p embassy-spacemit --all-targets --no-default-features --features executor -- -D warnings
for chip in k1-rcpu k3-rcpu0 k3-rcpu1; do
    cargo test -p embassy-spacemit --no-default-features --features "$chip,time-driver,executor"
    cargo clippy -p embassy-spacemit --all-targets --no-default-features --features "$chip,time-driver,executor" -- -D warnings
    if [[ $chip == k1-rcpu ]]; then target=riscv32imafc-unknown-none-elf; else target=riscv64gc-unknown-none-elf; fi
    cargo build -p embassy-spacemit --release --no-default-features --features "$chip,time-driver,executor" --target "$target"
done
log=$(mktemp)
trap 'rm -f "$log"' EXIT
reject() {
    local diagnostic=$1; shift
    if "$@" >"$log" 2>&1; then
        echo "invalid feature/target combination unexpectedly accepted: $*" >&2
        exit 1
    fi
    if ! grep -F "$diagnostic" "$log" >/dev/null; then cat "$log" >&2; exit 1; fi
    echo "Rejected as expected: $* ($diagnostic)"
}
reject 'time-driver requires a selected auxiliary core' cargo check -p embassy-spacemit --no-default-features --features time-driver
for incompatible in k1-rcpu,k3-rcpu0 k1-rcpu,k3-rcpu1 k3-rcpu0,k3-rcpu1 k1-rcpu,k3-rcpu0,k3-rcpu1; do
    reject 'select at most one auxiliary core' cargo check -p embassy-spacemit --no-default-features --features "$incompatible"
done
reject 'K1 requires RV32' cargo check -p embassy-spacemit --no-default-features --features k1-rcpu --target riscv64gc-unknown-none-elf
for chip in k3-rcpu0 k3-rcpu1; do
    reject 'K3 requires RV64' cargo check -p embassy-spacemit --no-default-features --features "$chip" --target riscv32imafc-unknown-none-elf
done
