#!/usr/bin/env bash
# Run from workspace root. Generic QEMU RV64 behavior is not SpacemiT bring-up.
set -euo pipefail
out=${CARGO_TARGET_DIR:-target}/spacemit-rt-validation
mkdir -p "$out"

# Check the actual cold-entry symbol/section, not just the ELF header. In
# particular, N308 vector alignment must not move Reset_Handler off the DT origin.
check_cold_layout() {
    local elf=$1 entry=$2 feature=$3 report=$4
    local symbols start reset vectors init
    symbols=$(llvm-readelf -s "$elf")
    printf '%s\n' "$symbols" > "$report.symbols.txt"
    start=$(awk '$8=="_start" {print "0x"$2}' <<< "$symbols")
    init=$(llvm-readelf -SW "$elf" | awk '$3==".init" {print "0x"$5}')
    [[ -n $start && -n $init ]]
    (( start == entry && init == entry ))
    # .init must be the first allocated section, before the separately aligned text.
    llvm-readelf -SW "$elf" | grep -Eq '\[ *1\] \.init +PROGBITS'
    if [[ $feature == n308 ]]; then
        reset=$(awk '$8=="Reset_Handler" {print "0x"$2}' <<< "$symbols")
        vectors=$(awk '$8=="vector_base" {print "0x"$2}' <<< "$symbols")
        [[ -n $reset && -n $vectors ]]
        (( reset == entry && vectors > reset && vectors % 64 == 0 ))
    fi
}

cargo test -p spacemit-rt --lib
for feature in n308 rt24-core0 rt24-core1; do
    if [[ $feature == n308 ]]; then
        target=riscv32imafc-unknown-none-elf
        entry=0x30800000 # synthetic link-only DT input, not a board claim
        abi='single-float ABI'
        extra=(-C link-arg=--defsym=ENTRY_POINT="$entry")
    else
        target=riscv64gc-unknown-none-elf
        entry=0x100200000
        [[ $feature == rt24-core1 ]] && entry=0x100800000
        abi='double-float ABI'
        extra=()
    fi
    cargo rustc -p spacemit-rt --example link_smoke --release --target "$target" \
        --features "$feature,link-smoke" -- -C link-arg=-Lspacemit-rt/link \
        "${extra[@]}" -C link-arg=-T"$feature".ld
    elf=$out/$feature.elf
    cp "${CARGO_TARGET_DIR:-target}/$target/release/examples/link_smoke" "$elf"
    llvm-readelf -hlS "$elf" > "$out/$feature.elf.txt"
    llvm-objdump -d --no-show-raw-insn "$elf" > "$out/$feature.disassembly.txt"
    grep -q "Entry point address: *$entry" "$out/$feature.elf.txt"
    grep -q "$abi" "$out/$feature.elf.txt"
    bits=64
    [[ $feature == n308 ]] && bits=32
    grep -q "Class: *ELF$bits" "$out/$feature.elf.txt"
    check_cold_layout "$elf" "$entry" "$feature" "$out/$feature"
    # Real non-word-sized bounds retained, no invented resource-table payload.
    llvm-readelf -s "$elf" | grep -q 'SMOKE_DATA'
    llvm-readelf -s "$elf" | grep -q 'SMOKE_BSS'
    grep -q 'mret' "$out/$feature.disassembly.txt"
    if [[ $feature == n308 ]]; then
        grep -q 'mscratchcswl\|0x349\|841' "$out/$feature.disassembly.txt"
    fi
    echo "PASS: $feature ELF class/entry/float ABI/startup+trap link"
done

# Linker must reject missing K1 DT entry instead of choosing a guessed address.
if cargo rustc -p spacemit-rt --example link_smoke --release \
    --target riscv32imafc-unknown-none-elf --features n308,link-smoke -- \
    -C link-arg=-Lspacemit-rt/link -C link-arg=-Tn308.ld > "$out/missing-entry.txt" 2>&1; then
    echo 'FAIL: missing K1 ENTRY_POINT accepted' >&2
    exit 1
fi
grep -Eq 'K1 requires host DT ENTRY_POINT|symbol not found: ENTRY_POINT' "$out/missing-entry.txt"
echo 'PASS: missing K1 DT entry rejected'
for invalid in 0x30200000 0x30800002; do
    if cargo rustc -p spacemit-rt --example link_smoke --release \
        --target riscv32imafc-unknown-none-elf --features n308,link-smoke -- \
        -C link-arg=-Lspacemit-rt/link -C link-arg=--defsym=ENTRY_POINT="$invalid" \
        -C link-arg=-Tn308.ld > "$out/invalid-$invalid.txt" 2>&1; then
        echo "FAIL: invalid K1 ENTRY_POINT $invalid accepted" >&2
        exit 1
    fi
    grep -Eq 'RAM overlaps resource table|K1 cold entry must be 4-byte aligned' \
        "$out/invalid-$invalid.txt"
    echo "PASS: invalid K1 entry $invalid rejected by linker contract"
done

# Normal cold DT entry need not obey the unsupported masked PM restart path.
cargo rustc -p spacemit-rt --example link_smoke --release \
    --target riscv32imafc-unknown-none-elf --features n308,link-smoke -- \
    -C link-arg=-Lspacemit-rt/link -C link-arg=--defsym=ENTRY_POINT=0x30800004 \
    -C link-arg=-Tn308.ld
elf=$out/n308-non64k-cold.elf
cp "${CARGO_TARGET_DIR:-target}/riscv32imafc-unknown-none-elf/release/examples/link_smoke" "$elf"
llvm-readelf -hlS "$elf" > "$out/n308-non64k-cold.elf.txt"
llvm-objdump -d --no-show-raw-insn "$elf" > "$out/n308-non64k-cold.disassembly.txt"
grep -q 'Entry point address: *0x30800004' "$out/n308-non64k-cold.elf.txt"
check_cold_layout "$elf" 0x30800004 n308 "$out/n308-non64k-cold"
echo 'PASS: K1 ELF entry/_start/Reset_Handler/first .init at 0x30800004, separate 64-byte-aligned ECLIC vectors'

# QEMU virt has no Nuclei ECLIC. Only RT24's standard ISA path is executed here.
for core in 0 1; do
    # A test-only linker with a separate data LMA exercises the byte copy loop.
    # Production vendor scripts intentionally keep ELF data loaded in place.
    lma=0x100300000
    [[ $core == 1 ]] && lma=0x100900000
    mkdir -p "$out/relocated-link"
    sed "s/  .data : ALIGN(16) {/  .data ALIGN(16) : AT($lma) {/" \
        spacemit-rt/link/common.ld > "$out/relocated-link/common.ld"
    # Select the test's common script explicitly, not Cargo's packaged original.
    sed "s|INCLUDE common.ld|INCLUDE $out/relocated-link/common.ld|" \
        "spacemit-rt/link/rt24-core$core.ld" > "$out/relocated-link/rt24-core$core.ld"
    cargo rustc -p spacemit-rt --example qemu_rt24 --release \
        --target riscv64gc-unknown-none-elf --features rt24-core"$core",link-smoke -- \
        -C link-arg=-T"$out/relocated-link/rt24-core$core.ld"
    elf=$out/qemu-rt24-core$core.elf
    cp "${CARGO_TARGET_DIR:-target}/riscv64gc-unknown-none-elf/release/examples/qemu_rt24" "$elf"
    llvm-readelf -hlS "$elf" > "$out/qemu-rt24-core$core.elf.txt"
    symbols=$(llvm-readelf -s "$elf")
    park=$(awk '$8=="spacemit_rt_park" {print "0x"$2}' <<< "$symbols")
    bss=$(awk '$8=="QEMU_BSS" {print "0x"$2}' <<< "$symbols")
    # Park the other QEMU hart without initializing the image's memory twice.
    timeout 15 qemu-system-riscv64 -machine virt -m 2304M -smp 2 -bios none \
        -display none -serial none -monitor none -semihosting-config enable=on,target=native \
        -device loader,file="$elf",cpu-num="$core" \
        -device loader,addr="$park",cpu-num="$((1-core))" \
        -device loader,addr="$bss",data=0xa5a5a5a5a5a5a5a5,data-len=8
    echo "PASS: QEMU RT24 core$core hart entry, relocated data copy, poisoned BSS clear, mepc return, GPR+FPR+fcsr preservation"
done
