#!/usr/bin/env bash
# No hardware. Requires sibling generated data, research inputs, LLVM and QEMU.
set -euo pipefail
cd "$(dirname "$0")/.."
research=${1:-/tmp/spacemit-research}
cargo fmt --all -- --check
cargo test --locked --workspace
cargo clippy --locked -p spacemit-rpmi -p spacemit-ipc -p spacemit-rt -p spacemit-firmware --lib --tests -- -D warnings
bash embassy-spacemit/check.sh
bash spacemit-rt/tests/smoke.sh
for target in riscv32imafc-unknown-none-elf riscv64gc-unknown-none-elf; do
    cargo build --locked -p spacemit-rpmi --release --target "$target"
    cargo build --locked -p spacemit-ipc --release --example resource-object --target "$target"
    llvm-readelf -SW "target/$target/release/examples/resource-object" > "target/resource-object-$target.readelf.txt"
done
python3 tools/check-c-oracle.py "$research/esos-full"
python3 tools/check-async-bus-oracle.py "$research/esos-full"
# Generator checks its pinned C inputs, compiles fixtures from actual C layouts.
python3 spacemit-ipc/tests/generate_fixtures.py "$research/esos-full"
bash tools/build-firmware.sh
python3 tools/audit-target.py
if command -v mkimage >/dev/null && command -v dtc >/dev/null; then
    python3 tools/test_tools.py
else
    nix-shell -p ubootTools dtc --run 'python3 tools/test_tools.py'
fi
(
    cd ../spacemit-data
    cargo run --locked --manifest-path spacemit-data-gen/Cargo.toml -- --check
    cargo test --locked --manifest-path spacemit-data-gen/Cargo.toml
    bash scripts/check.sh
    python3 scripts/verify-sources.py "$research"
    python3 scripts/verify-source-layout.py "$research"
)
test -z "$(git diff --cached --name-only)"
test -z "$(git -C ../spacemit-data diff --cached --name-only)"
echo 'Software-only integrated checks passed; no staged files; physical deployment remains blocked.'
