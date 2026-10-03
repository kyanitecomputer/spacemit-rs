#!/usr/bin/env python3
"""Fail-closed input collection gate, not a board or cache certification tool."""

import argparse
import hashlib
import json
import pathlib
import struct


def missing_inputs(config):
    required = [
        "board_revision",
        "linux_revision",
        "opensbi_revision",
        "uboot_revision",
        "uart_input_hz",
        "ownership_irq_threshold_review",
        "pm_paths_disabled_review",
        "noncacheable_mapping_proof",
        "rpmi_core1_disabled_review",
        "resource_and_rings_and_buffers_three_views",
        "dtb_placement_review",
    ]
    errors = ["missing " + name for name in required if not config.get(name)]
    for name in ["dtb", "vendor_core0", "vendor_fit_recipe", "host_config"]:
        path = config.get(name + "_path")
        digest = config.get(name + "_sha256")
        if not path or not digest:
            errors.append("missing pinned " + name)
            continue
        data = pathlib.Path(path).read_bytes()
        if hashlib.sha256(data).hexdigest() != digest:
            errors.append(name + " hash mismatch")
        if name == "dtb" and (
            len(data) < 40
            or data[:4] != b"\xd0\x0d\xfe\xed"
            or struct.unpack_from(">I", data, 4)[0] != len(data)
        ):
            errors.append("invalid DTB header/size")
        if name == "vendor_core0" and data[:6] != b"\x7fELF\x02\x01":
            errors.append("vendor core0 must be actual ELF64")
        if name == "host_config":
            text = data.decode()
            for symbol in ["CONFIG_PM_SLEEP", "CONFIG_SUSPEND", "CONFIG_HIBERNATION"]:
                if f"# {symbol} is not set" not in text:
                    errors.append("unsupported host PM not disabled: " + symbol)
    return errors


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("contract")
    args = p.parse_args()
    errors = missing_inputs(json.loads(pathlib.Path(args.contract).read_text()))
    # Even complete documents still require an actual independently reviewed
    # adapter, runtime contract binding and matched vendor FIT/DT recipe.
    errors.append(
        "no reviewed physical board adapter/BOARD_CONTRACT installed; deployment unavailable"
    )
    raise SystemExit("\n".join(errors))
