#!/usr/bin/env python3
"""K3 FIT structural fixture only. Production packaging remains fail-closed.

Normal mixed firmware MUST use supplied real vendor core0, matched vendor FIT
recipe/DTBs and a reviewed physical contract. No such inputs were supplied here.
This tool never labels a synthetic core0 or absent-contract Rust image deployable.
"""

import argparse
import hashlib
import os
import pathlib
import shutil
import struct
import subprocess


def nodes(data):
    """Bounded FDT token reader for independent generated FIT payload checks."""
    magic, total, off, strings, _, version, _, _, string_size, size = (
        struct.unpack_from(">10I", data)
    )
    if magic != 0xD00DFEED or total != len(data) or version < 17:
        raise ValueError("bad FIT FDT header")
    if off + size > total or strings + string_size > total:
        raise ValueError("bad FDT bounds")
    result = {}
    stack = []
    cursor = off
    end = off + size
    while cursor < end:
        token = struct.unpack_from(">I", data, cursor)[0]
        cursor += 4
        if token == 1:
            zero = data.index(b"\0", cursor, end)
            stack.append(data[cursor:zero].decode())
            cursor = (zero + 4) & ~3
        elif token == 2:
            stack.pop()
        elif token == 3:
            length, index = struct.unpack_from(">II", data, cursor)
            cursor += 8
            if cursor + length > end or index >= string_size:
                raise ValueError("bad FDT property")
            start = strings + index
            name = data[
                start : data.index(b"\0", start, strings + string_size)
            ].decode()
            result[("/".join(stack), name)] = data[cursor : cursor + length]
            cursor = (cursor + length + 3) & ~3
        elif token == 9:
            if stack:
                raise ValueError("unbalanced FDT")
            return result
        elif token != 4:
            raise ValueError("bad FDT token")
    raise ValueError("missing FDT end")


def package(core0, core1, output, software_fixture=False):
    if not software_fixture:
        raise ValueError(
            "deployment blocked: no reviewed physical contract, matched vendor core0/FIT/DTB/host configuration supplied; use --software-fixture ONLY for structural tests"
        )
    core0 = pathlib.Path(core0).resolve()
    core1 = pathlib.Path(core1).resolve()
    output = pathlib.Path(output).resolve()
    for file in [core0, core1]:
        if file.read_bytes()[:6] != b"\x7fELF\x02\x01":
            raise ValueError("K3 payload must be ELF64 LE")
    output.parent.mkdir(parents=True, exist_ok=True)
    work = output.parent / (output.stem + "-inputs")
    work.mkdir(exist_ok=True)
    shutil.copyfile(core0, work / "core0.elf")
    shutil.copyfile(core1, work / "core1.elf")
    its = """/dts-v1/;
/ {
    description = "NON-DEPLOYABLE software fixture; no board DTB or physical contract";
    #address-cells = <2>;
    images {
        rcpu0-fw { description = "STRUCTURAL FIXTURE ONLY core0, not vendor management";
            data = /incbin/("core0.elf"); type = "standalone"; os = "esos";
            arch = "riscv"; compression = "none";
            load = <1 0x200000>; entry = <1 0x200000>;
            hash { algo = "sha256"; };
        };
        rcpu1-fw { description = "Rust core1 absent physical contract";
            data = /incbin/("core1.elf"); type = "standalone"; os = "esos";
            arch = "riscv"; compression = "none";
            load = <1 0x800000>; entry = <1 0x800000>;
            hash { algo = "sha256"; };
        };
    };
    configurations { default = "software-test";
        software-test { description = "NOT a board boot configuration";
            loadables = "rcpu0-fw", "rcpu1-fw";
        };
    };
};
"""
    (work / "image.its").write_text(its)
    subprocess.run(
        ["mkimage", "-f", "image.its", str(output)],
        cwd=work,
        env={**os.environ, "SOURCE_DATE_EPOCH": "0"},
        check=True,
    )
    properties = nodes(output.read_bytes())
    for name, file, address in [
        ("rcpu0-fw", core0, 0x100200000),
        ("rcpu1-fw", core1, 0x100800000),
    ]:
        node = "/images/" + name
        payload = file.read_bytes()
        if properties[(node, "data")] != payload:
            raise ValueError("FIT payload mismatch")
        for field in ["load", "entry"]:
            if struct.unpack(">Q", properties[(node, field)])[0] != address:
                raise ValueError("FIT 64-bit address mismatch")
        if (
            properties[(node, "compression")] != b"none\0"
            or properties[(node + "/hash", "value")] != hashlib.sha256(payload).digest()
        ):
            raise ValueError("FIT compression/hash mismatch")
    if (
        properties[("/configurations/software-test", "loadables")]
        != b"rcpu0-fw\0rcpu1-fw\0"
    ):
        raise ValueError("FIT dispatch names mismatch")
    return output


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--core0", required=True)
    p.add_argument("--core1", required=True)
    p.add_argument("--output", required=True)
    p.add_argument("--software-fixture", action="store_true")
    args = p.parse_args()
    print(package(args.core0, args.core1, args.output, args.software_fixture))
