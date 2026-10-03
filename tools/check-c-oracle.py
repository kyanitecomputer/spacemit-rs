#!/usr/bin/env python3
"""Rebuild unmodified pinned C Base/context/transport, never use /tmp binaries."""

import hashlib
import json
import os
import pathlib
import re
import subprocess
import sys

BASE_TEST_NAMES = (
    "RPMI_BASE_SRV_ENABLE_NOTIFICATION",
    "RPMI_BASE_SRV_GET_IMPLEMENTATION_VERSION",
    "RPMI_BASE_SRV_GET_IMPLEMENTATION_IDN",
    "RPMI_BASE_SRV_GET_SPEC_VERSION",
    "RPMI_BASE_SRV_GET_PLATFORM_INFO",
    "RPMI_BASE_SRV_PROBE_SERVICE_GROUP",
    "RPMI_BASE_SRV_GET_ATTRIBUTES",
)


def validate_base_results(stdout: bytes):
    """Pinned C test_common can return zero after failed or skipped assertions.

    Accept only its known banners and exactly seven named successful results;
    any other diagnostic (including failure/allocation/skip) fails the gate.
    """
    banners = {
        "Test Base Service Group",
        "Executing Base Service Group Default test scenario :",
        "-------------------------------------------------",
    }
    results = []
    for line in stdout.decode("utf-8").splitlines():
        line = line.strip()
        if not line or line in banners:
            continue
        match = re.fullmatch(r"(RPMI_BASE_SRV_[A-Z_]+)\s*:\s*Succeeded!", line)
        if match is None:
            raise ValueError(f"unexpected C Base diagnostic/result: {line}")
        results.append(match.group(1))
    if sorted(results) != sorted(BASE_TEST_NAMES):
        raise ValueError("C Base requires exactly the seven expected named successes")


def main(source_path):
    repo = pathlib.Path(__file__).resolve().parent.parent
    source = pathlib.Path(source_path) / "components/librpmi"
    out = repo / "target/c-oracle"
    out.mkdir(parents=True, exist_ok=True)
    shim = repo / "tools/c-oracle"
    for name, expected in json.loads((shim / "sources.json").read_text()).items():
        if hashlib.sha256((source / name).read_bytes()).hexdigest() != expected:
            raise SystemExit(f"pinned C source mismatch: {name}")
    cc = [
        os.environ.get("CC", "cc"),
        "-std=gnu11",
        "-pthread",
        "-I" + str(shim),
        "-I" + str(source / "include"),
        "-I" + str(source / "lib"),
        "-I" + str(source / "test"),
    ]
    common = [
        str(source / "lib" / name)
        for name in [
            "rpmi_context.c",
            "rpmi_shmem.c",
            "rpmi_transport.c",
            "rpmi_transport_shmem.c",
            "rpmi_service_group_sysmsi.c",
        ]
    ]
    for name, inputs in [
        (
            "test_base",
            [
                source / "test/test_base.c",
                source / "test/test_common.c",
                source / "test/test_log.c",
            ],
        ),
        (
            "fixtures",
            [
                shim / "fixtures.c",
                source / "test/test_common.c",
                source / "test/test_log.c",
            ],
        ),
    ]:
        subprocess.run(
            cc + common + [str(p) for p in inputs] + ["-o", str(out / name)], check=True
        )
        result = subprocess.run([str(out / name)], check=True, capture_output=True)
        (out / (name + ".log")).write_bytes(result.stdout)
        if name == "test_base":
            validate_base_results(result.stdout)
        if (
            name == "fixtures"
            and result.stdout
            != (repo / "spacemit-rpmi/tests/fixtures/base.jsonl").read_bytes()
        ):
            raise SystemExit("C Base fixture bytes differ from checked-in oracle")
    print("Pinned unmodified C Base scenarios and all seven exact fixtures: PASS")


if __name__ == "__main__":
    main(sys.argv[1] if len(sys.argv) > 1 else "/tmp/spacemit-research/esos-full")
