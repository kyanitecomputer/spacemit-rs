#!/usr/bin/env python3
"""Audit emitted runtime frames, not source text or physical execution.

Requires LLVM tools. Run after build-firmware.sh. Stack reservations and trap
frames are checked; whole-program peak stack use is explicitly NOT proven.
"""

import argparse
import hashlib
import importlib.util
import pathlib
import re
import subprocess

GPRS = ["zero", "ra", "sp", "gp", "tp", "t0", "t1", "t2", "s0", "s1"] + [
    f"a{i}" for i in range(8)
] + [f"s{i}" for i in range(2, 12)] + [f"t{i}" for i in range(3, 7)]
FPRS = [f"ft{i}" for i in range(8)] + ["fs0", "fs1"] + [
    f"fa{i}" for i in range(8)
] + [f"fs{i}" for i in range(2, 12)] + [f"ft{i}" for i in range(8, 12)]


def require(condition, message):
    if not condition:
        raise ValueError(message)


def llvm(tool, *args):
    return subprocess.check_output([tool, *map(str, args)], text=True)


def frame_instructions(disassembly, symbol):
    """Local assembler labels have zero size: stop at the actual mret."""
    match = re.search(rf"^[0-9a-f]+ <{re.escape(symbol)}>:$", disassembly, re.M)
    if match is None:
        raise ValueError(f"missing emitted {symbol}")
    instructions = []
    for line in disassembly[match.end():].splitlines():
        match = re.match(r"\s*[0-9a-f]+:\s+(\S+)(?:\s+(.*))?", line)
        if match:
            instructions.append((match[1], match[2] or ""))
            if match[1] == "mret":
                return instructions
    raise ValueError(f"{symbol} has no mret")


def audit_frame(instructions, word, eclic):
    frame = 72 * word
    store, load = ("sw", "lw") if word == 4 else ("sd", "ld")
    fpstore, fpload = ("fsw", "flw") if word == 4 else ("fsd", "fld")
    emitted = [(op, re.sub(r"\s+", "", args)) for op, args in instructions]

    def count(op, args):
        return emitted.count((op, args))

    def memory_ops(op):
        result = []
        for mnemonic, args in emitted:
            if mnemonic == op:
                match = re.fullmatch(r"(\w+),(0x[0-9a-f]+|\d+)\(sp\)", args)
                if match is None:
                    raise ValueError(f"unexpected frame operand {op} {args}")
                result.append((match[1], int(match[2], 0)))
        return result

    gpr_saved = memory_ops(store)
    gpr_restored = memory_ops(load)
    for n in [1, *range(3, 32)]:
        expected = (GPRS[n], (8 + n) * word)
        require(gpr_saved.count(expected) == 1, f"GPR save mismatch: {expected}")
        require(gpr_restored.count(expected) == 1, f"GPR restore mismatch: {expected}")
    # x0 is zero; x2 records the entry stack, never restored over the stack swap.
    require(("zero", 8 * word) in gpr_saved, "missing x0 slot")
    require(("t0", 10 * word) in gpr_saved, "missing entry SP slot")
    require(not any(r == "sp" for r, _ in gpr_restored), "restoring captured SP")
    fp_expected = [(r, (40 + n) * word) for n, r in enumerate(FPRS)]
    require(memory_ops(fpstore) == fp_expected, "FP save set/width/offset mismatch")
    require(memory_ops(fpload) == fp_expected, "FP restore set/width/offset mismatch")
    require(count("addi", f"sp,sp,-{frame:#x}") == 1, "frame allocation mismatch")
    require(count("addi", f"sp,sp,{frame:#x}") == 1, "frame deallocation mismatch")
    require(count("frcsr", "t0") == count("fscsr", "t0") == 1, "FCSR mismatch")
    require(count("csrr", "t0,mstatus") == count("csrw", "mstatus,t0") == 1,
            "mstatus mismatch")
    require(count("csrw", "mepc,t0") == 1, "mepc restore mismatch")
    for csr, slot in (("mstatus", 1), ("mtval", 3)) + (
        () if eclic else (("mepc", 0), ("mcause", 2))
    ):
        i = emitted.index(("csrr", f"t0,{csr}"))
        require(emitted[i + 1] == (store, f"t0,{slot * word:#x}(sp)"),
                f"{csr} capture offset mismatch")
    for csr, slot in (("mepc", 0), ("mstatus", 1)) + (
        (("0x7c4", 4), ("mcause", 2)) if eclic else ()
    ):
        i = emitted.index(("csrw", f"{csr},t0"))
        require(emitted[i - 1] == (load, f"t0,{slot * word:#x}(sp)"),
                f"{csr} restore offset mismatch")
    require(emitted.index(("csrr", "t0,mstatus")) < next(
        i for i, (op, _) in enumerate(emitted) if op == fpstore
    ), "mstatus captured after FP state changed")
    require(emitted.index(("csrw", "mstatus,t0")) > max(
        i for i, (op, _) in enumerate(emitted) if op == fpload
    ), "FS restored before FP registers")
    require(not any(op in ("csrsi", "csrs") and args.startswith("mstatus,")
                    for op, args in emitted), "trap enables interrupts")
    if eclic:
        require(count("csrrw", "sp,0x349,sp") == 2, "N308 swap mismatch")
        for csr, slot in (("0x7ef", "0x0"), ("0x7ee", "0x2"), ("0x7eb", "0x4")):
            require(count("csrwi", f"{csr},{slot}") == 1, "N308 PUSH mismatch")
        require(count("csrw", "0x7c4,t0") == 1, "N308 MSUBM restore mismatch")
    else:
        require(count("csrr", "t0,mepc") == count("csrr", "t0,mcause") == 1,
                "RT24 cause/PC capture mismatch")
    require(any("<spacemit_rt_trap>" in args for _, args in instructions),
            "frame not dispatched to Rust trap hook")
    return frame


def audit(path, image):
    spec = importlib.util.spec_from_file_location(
        "validate_elf", pathlib.Path(__file__).with_name("validate-elf.py")
    )
    if spec is None or spec.loader is None:
        raise ValueError("cannot load ELF validator")
    validator = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(validator)
    validator.validate(path, image)
    dis = llvm("llvm-objdump", "-d", "--no-show-raw-insn", path)
    metadata = llvm("llvm-readelf", "-h", "-A", path)
    word = 4 if image == "k1" else 8
    require("Stack alignment is 16-bytes" in metadata, "ABI stack alignment")
    require(("rv32i" if word == 4 else "rv64i") in metadata, "ISA class")
    # A is in both pinned vendor -march strings; do not mistake AMOs for a bug.
    for extension in ("_m", "_a", "_f", "_c") + (() if word == 4 else ("_d",)):
        require(extension in metadata, f"missing target attribute {extension}")
    symbols = ["exc_entry", "irq_entry"] if word == 4 else ["trap_entry"]
    frames = {s: audit_frame(frame_instructions(dis, s), word, word == 4) for s in symbols}
    nm = llvm("llvm-nm", "-C", path)
    require(not re.search(r"\b(?:malloc|free|__rust_alloc|_Unwind_\w+)\b", nm),
            "allocator/unwinder linked")
    immediate_frames = [int(n, 16) for n in re.findall(
        r"addi\s+sp, sp, -0x([0-9a-f]+)", dis
    )]
    print(f"{path}: sha256={hashlib.sha256(path.read_bytes()).hexdigest()} "
          f"frames={frames}, largest immediate SP decrement={max(immediate_frames)}, "
          "ELF/ABI/absent-contract gate: PASS")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=pathlib.Path, nargs="?", default="target/integration")
    args = parser.parse_args()
    for profile in ("debug", "release"):
        for image in ("k1", "k3-1", "k3-0-experimental"):
            audit(args.directory / f"{image}-{profile}.elf", image)
    print("No executed-hardware, whole-program stack bound, or HAL MMIO-width claim.")
