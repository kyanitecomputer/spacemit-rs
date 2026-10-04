#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0 OR MIT
"""Compile pinned numeric C facts and actual Rust constants, not vendor drivers.

Unsigned BIT is a host-only shim for 32-bit numeric values (avoids signed BIT31
shift UB). This proves encodings, not ISR behavior, IRQ routing or physical buses.
"""
import argparse
import hashlib
import re
import subprocess
import tempfile
from pathlib import Path

PINS = {
    "i2c/i2c-k1.h": "1330c98d044b66738104720c491bd447dac04347f8eb6819b0a21f7baf08aa33",
    "spi/k1x_spi.h": "c08ba6e393a6486fd146499373817a06ad256a6b7e9d57697e0824e94c0b32bb",
}
# (Rust expression from actual HAL source, pinned vendor numeric expression).
I2C = {
    "start": ("START", "CR_START"), "stop": ("STOP", "CR_STOP"),
    "nak": ("NAK", "CR_ACKNAK"), "byte": ("BYTE", "CR_TB"),
    "tx": ("TX_EMPTY", "SR_ITE"), "rx": ("RX_FULL", "SR_IRF"),
    "stop_status": ("STOPPED", "SR_MSD"), "stop_irq": ("STOP_IRQ", "CR_MSDIE"),
    "arbitration": ("ARBITRATION", "SR_ALD"), "bus_error": ("BUS_ERROR", "SR_BED"),
    "overrun": ("OVERRUN", "SR_RXOV"), "ack_status": ("ACK_NAK", "SR_ACKNAK"),
    "busy": ("BUSY", "SR_UB | SR_IBB | SR_EBB"),
    "events": ("EVENTS", "SR_ALD | SR_BED | SR_RXOV | SR_ITE | SR_IRF | SR_MSD"),
    "all_irq_bits": ("IRQ_BITS", "CR_ALDIE | CR_DTEIE | CR_DRFIE | CR_BEIE | CR_SADIE | CR_SSDIE | CR_MSDIE | CR_TXDONEIE | CR_TXEIE | CR_RXHFIE | CR_RXFIE | CR_RXOVIE"),
    "tx_irq_bits": ("ERRORS | STOP_IRQ | TX_EMPTY", "CR_ALDIE | CR_BEIE | CR_RXOVIE | CR_MSDIE | CR_DTEIE"),
    "rx_irq_bits": ("ERRORS | STOP_IRQ | RX_FULL", "CR_ALDIE | CR_BEIE | CR_RXOVIE | CR_MSDIE | CR_DRFIE"),
    "final_read": ("BYTE | STOP | NAK", "CR_TB | CR_STOP | CR_ACKNAK"),
}
SPI = {
    "busy": ("BUSY", "BIT_SSP_BSY"), "tx": ("TX_SPACE", "BIT_SSP_TNF"),
    "rx": ("RX_DATA", "BIT_SSP_RNE"), "tx_level": ("TX_LEVEL", "SSP_SSSR_TFL_MSK"),
    "errors": ("ERRORS", "BIT_SSP_ROR | BIT_SSP_BCE"),
    "tx_irq": ("TX_IRQ", "BIT_SSP_TIE"), "rx_irq": ("RX_IRQ", "BIT_SSP_RIE"),
    "count_irq": ("COUNT_IRQ", "BIT_SSP_EBCEI"),
    "underrun_mask": ("UNDERRUN_MASK", "BIT_SSP_TIM"),
    "overrun_mask": ("OVERRUN_MASK", "BIT_SSP_RIM"),
    "masked": ("MASKED", "BIT_SSP_TIM | BIT_SSP_RIM"),
    "active_rx": ("UNDERRUN_MASK | COUNT_IRQ | RX_IRQ", "BIT_SSP_TIM | BIT_SSP_EBCEI | BIT_SSP_RIE"),
    "threshold_fields": ("FIFO_THRESHOLDS", "BITS_SSP_RFT(31) | BITS_SSP_TFT(31)"),
}


def run(command):
    return subprocess.run(command, check=True, text=True, capture_output=True).stdout


def pinned(root, relative):
    path = root / "bsp/spacemit/drivers" / relative
    data = path.read_bytes()
    if hashlib.sha256(data).hexdigest() != PINS[relative]:
        raise ValueError(f"source hash mismatch: {path}")
    return data.decode()


def compile_facts(root, scratch):
    header = pinned(root, "i2c/i2c-k1.h")
    # Numeric facts only; no includes, structs or copied vendor commentary.
    enums = re.findall(r"\b((?:CR|SR)_[A-Z0-9_]+)\s*=\s*(BIT\(\d+\))\s*,", header)
    if len(enums) != 48:
        raise ValueError(f"unexpected I2C numeric enum inventory: {len(enums)}")
    c = "#include <stdint.h>\n#include <stdio.h>\n#define BIT(n) (UINT32_C(1) << (n))\n"
    c += "enum {\n" + "\n".join(f"{name} = {value}," for name, value in enums) + "\n};\n"
    spi = pinned(root, "spi/k1x_spi.h")
    definitions = re.findall(r"^#define\s+(?:BIT_SSP_[A-Z0-9_]+|BITS_SSP_[RT]FT\(_X_\)|SSP_SSSR_TFL_MSK)\s+[^\n]+", spi, re.M)
    c += "\n".join(definitions) + "\nint main(void) {\n"
    workspace = Path(__file__).resolve().parent.parent
    rust = ""
    for bus, cases in [("i2c", I2C), ("spi", SPI)]:
        c += "\n".join(f'printf("{bus}.{name}=%u\\n", (uint32_t)({expr}));' for name, (_, expr) in cases.items()) + "\n"
        rust += f"mod {bus} {{\n"
        for filename in [f"{bus}.rs", f"{bus}_async.rs"]:
            source = (workspace / "embassy-spacemit/src" / filename).read_text()
            rust += "\n".join(re.findall(r"^const [A-Z_]+: u32\s*=\s*[^;]+;", source, re.M)) + "\n"
        rust += "pub fn emit() {\n" + "\n".join(f'println!("{bus}.{name}={{}}", {expr});' for name, (expr, _) in cases.items()) + "\n}}\n"
    c += "return 0;\n}\n"
    rust += "fn main() { i2c::emit(); spi::emit(); }\n"
    (scratch / "facts.c").write_text(c)
    (scratch / "facts.rs").write_text(rust)
    run(["clang", "-std=c11", "-Wall", "-Werror", str(scratch / "facts.c"), "-o", str(scratch / "c-facts")])
    run(["rustc", "--edition=2024", "-A", "dead_code", str(scratch / "facts.rs"), "-o", str(scratch / "rust-facts")])
    native = run([str(scratch / "c-facts")])
    actual = run([str(scratch / "rust-facts")])
    if native != actual:
        raise ValueError(f"C/Rust numeric mismatch\nC:\n{native}\nRust:\n{actual}")
    print(actual, end="")
    print(f"{len(I2C) + len(SPI)} pinned native-C/Rust numeric encodings match; not a driver differential or hardware proof.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("esos_root", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="spacemit-async-bus-") as directory:
        compile_facts(args.esos_root.resolve(), Path(directory))


if __name__ == "__main__":
    main()
