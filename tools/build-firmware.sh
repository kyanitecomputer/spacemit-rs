#!/usr/bin/env bash
# All images are linked software artifacts, fail closed on the absent contract.
set -euo pipefail
cd "$(dirname "$0")/.."
out=target/integration
mkdir -p "$out"
for profile in debug release; do
    args=()
    [[ $profile == release ]] && args+=(--release)
    for image in k1 k3-1 k3-0-experimental; do
        extra=()
        case $image in
            k1) target=riscv32imafc-unknown-none-elf; feature=k1-rcpu; script=n308.ld; extra=(-C link-arg=--defsym=ENTRY_POINT=0x30800004);;
            k3-1) target=riscv64gc-unknown-none-elf; feature=k3-rcpu1; script=rt24-core1.ld;;
            k3-0-experimental) target=riscv64gc-unknown-none-elf; feature=k3-rcpu0-experimental; script=rt24-core0.ld;;
        esac
        cargo rustc --locked -p spacemit-firmware --bin auxiliary --target "$target" --no-default-features --features "$feature" "${args[@]}" -- \
            -C link-arg=-Lspacemit-rt/link "${extra[@]}" -C link-arg=-T"$script" -C link-arg=--defsym=MAIN_STACK_SIZE=65536
        cp "target/$target/$profile/auxiliary" "$out/$image-$profile.elf"
        python3 tools/validate-elf.py "$out/$image-$profile.elf" --image "$image"
        llvm-readelf -hlSW "$out/$image-$profile.elf" > "$out/$image-$profile.readelf.txt"
        cargo clippy --locked -p spacemit-firmware --bin auxiliary --target "$target" --no-default-features --features "$feature" "${args[@]}" -- -D warnings
    done
done
