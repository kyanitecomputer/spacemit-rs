#!/usr/bin/env python3
"""Strict integrated ELF layout gate. No ELF entry result proves hardware boot."""

import argparse
import pathlib
import struct


def validate(path, image, k1_entry=0x30800004):
    data = pathlib.Path(path).read_bytes()

    def require(ok, message):
        if not ok:
            raise ValueError(message)

    require(data[:4] == b"\x7fELF" and data[5] == 1, "expected little-endian ELF")
    bits = 32 if data[4] == 1 else 64
    require(data[4] in (1, 2), "ELF class")
    fmt = "<HHIIIIIHHHHHH" if bits == 32 else "<HHIQQQIHHHHHH"
    hdr = struct.unpack_from(fmt, data, 16)
    (
        typ,
        machine,
        _,
        entry,
        phoff,
        shoff,
        flags,
        _,
        phsize,
        phnum,
        shsize,
        shnum,
        names,
    ) = hdr
    expected_entry, resource = {
        "k1": (k1_entry, 0x302FC000),
        "k3-1": (0x100800000, 0x100CFC000),
        "k3-0-experimental": (0x100200000, 0x1006FC000),
    }[image]
    require(
        typ == 2 and machine == 243 and entry == expected_entry,
        "entry/type/ISA mismatch",
    )
    require(bits == (32 if image == "k1" else 64), "target class mismatch")
    require(flags & 6 == (2 if bits == 32 else 4), "hard-float ABI mismatch")
    loads = []
    for n in range(phnum):
        if bits == 32:
            t, off, va, pa, fs, ms, f, _align = struct.unpack_from(
                "<IIIIIIII", data, phoff + n * phsize
            )
        else:
            t, f, off, va, pa, fs, ms, _align = struct.unpack_from(
                "<IIQQQQQQ", data, phoff + n * phsize
            )
        if t != 1:
            continue
        require(
            fs <= ms and off + fs <= len(data) and va == pa,
            "bad PT_LOAD extent/address view",
        )
        require(
            (entry <= va and va + ms <= entry + 0x200000)
            or (resource <= va and va + ms <= resource + 0x4000),
            "PT_LOAD outside reviewed linker reservation",
        )
        require(not (f & 1 and f & 2), "writable executable PT_LOAD")
        for oldva, oldsize, _ in loads:
            require(va + ms <= oldva or oldva + oldsize <= va, "overlapping PT_LOAD")
        loads.append((va, ms, f))
    require(
        any(va <= entry < va + size and f & 1 for va, size, f in loads),
        "entry not in executable LOAD",
    )
    shfmt = "<IIIIIIIIII" if bits == 32 else "<IIQQQQIIQQ"
    sections = [
        struct.unpack_from(shfmt, data, shoff + i * shsize) for i in range(shnum)
    ]
    ns = sections[names]
    strings = data[ns[4] : ns[4] + ns[5]]

    def name(index):
        return strings[index : strings.index(b"\0", index)].decode()

    byname = {name(s[0]): s for s in sections}
    require(
        byname[".init"][3] == entry and byname[".init"][2] & 2,
        "cold entry section displaced",
    )
    r = byname[".resource_table"]
    require(
        r[3] == resource and r[5] == 256 and r[8] == 256 and r[2] & 3 == 3,
        "resource-table address/size/align/writability",
    )
    table = data[r[4] : r[4] + r[5]]
    fixture = (
        pathlib.Path(__file__).resolve().parent.parent
        / "spacemit-ipc/tests/fixtures"
        / ("resource-k1.bin" if image == "k1" else "resource-k3.bin")
    )
    require(
        table == fixture.read_bytes(), "resource bytes differ from pinned C fixture"
    )
    require(".dtb_table" not in byname, "unreviewed DTB placement")
    symbols = {}
    sym = byname[".symtab"]
    linked = sections[sym[6]]
    st = data[linked[4] : linked[4] + linked[5]]
    for off in range(sym[4], sym[4] + sym[5], sym[9]):
        if bits == 32:
            n, v, z, _info, _other, sec = struct.unpack_from("<IIIBBH", data, off)
        else:
            n, _info, _other, sec, v, z = struct.unpack_from("<IBBHQQ", data, off)
        symbol = st[n : st.index(b"\0", n)].decode()
        symbols[symbol] = (v, z, sec)
    require(symbols["_start"][0] == entry, "_start mismatch")
    for symbol in [
        "spacemit_rt_initialize",
        "spacemit_rt_main",
        "spacemit_rt_trap",
        "BOARD_CONTRACT",
    ]:
        require(symbol in symbols, "missing concrete integration symbol " + symbol)
    v, z, sec = symbols["BOARD_CONTRACT"]
    section = sections[sec]
    require(
        section[1] == 8
        or data[section[4] + v - section[3] : section[4] + v - section[3] + z]
        == bytes(z),
        "shipped contract must be absent, not fabricated",
    )
    require(
        symbols["__StackTop"][0] - symbols["__StackLimit"][0] == 65536,
        "integration stack budget mismatch",
    )
    if image == "k1":
        require(
            symbols["Reset_Handler"][0] == entry
            and symbols["vector_base"][0] % 64 == 0,
            "N308 cold/vector entry mismatch",
        )
    return f"{image}: ELF{bits} entry={entry:#x}, {len(loads)} LOADs, writable C-exact resource={resource:#x}/256, absent physical contract: PASS"


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("elf")
    p.add_argument(
        "--image", required=True, choices=["k1", "k3-1", "k3-0-experimental"]
    )
    p.add_argument("--k1-entry", type=lambda v: int(v, 0), default=0x30800004)
    args = p.parse_args()
    print(validate(args.elf, args.image, args.k1_entry))
