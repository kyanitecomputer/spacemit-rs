#!/usr/bin/env python3
"""Independent negative ELF/physical-input gates and deterministic FIT fixture."""

import importlib.util
import json
import pathlib
import struct
import subprocess
import unittest

ROOT = pathlib.Path(__file__).resolve().parent.parent


def load(name):
    spec = importlib.util.spec_from_file_location(name, ROOT / "tools" / (name + ".py"))
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


elf = load("validate-elf")
fit = load("package-fit")
preflight = load("preflight")
oracle = load("check-c-oracle")
audit = load("audit-target")


class EmittedFrames(unittest.TestCase):
    def test_actual_frames_and_mutated_instructions(self):
        for image, word, symbol in [("k1", 4, "irq_entry"), ("k3-1", 8, "trap_entry")]:
            path = ROOT / "target/integration" / f"{image}-release.elf"
            dis = audit.llvm("llvm-objdump", "-d", "--no-show-raw-insn", path)
            instructions = audit.frame_instructions(dis, symbol)
            self.assertEqual(audit.audit_frame(instructions, word, word == 4), 72 * word)
            store = "sw" if word == 4 else "sd"
            fpstore = "fsw" if word == 4 else "fsd"
            # Mutate actual compiler/assembler output, not a matching hand-built frame.
            missing_ra = [i for i in instructions if i != (store, f"ra, {9 * word:#x}(sp)")]
            with self.assertRaisesRegex(ValueError, "GPR save mismatch"):
                audit.audit_frame(missing_ra, word, word == 4)
            wrong_width = [("sw" if op == "fsw" else "sd", args) if op == fpstore
                           else (op, args) for op, args in instructions]
            with self.assertRaisesRegex(ValueError, "FP save"):
                audit.audit_frame(wrong_width, word, word == 4)
            enable_mie = [("csrsi", "mstatus, 0x8"), *instructions]
            with self.assertRaisesRegex(ValueError, "enables interrupts"):
                audit.audit_frame(enable_mie, word, word == 4)


class OracleResults(unittest.TestCase):
    @staticmethod
    def successes():
        return b"Test Base Service Group\n" + b"".join(
            f"{name}\t : Succeeded!\n".encode() for name in oracle.BASE_TEST_NAMES
        )

    def test_exact_seven_named_successes_accepted(self):
        oracle.validate_base_results(self.successes())

    def test_failed_assertion_with_exit_zero_rejected(self):
        result = subprocess.CompletedProcess(
            ["test_base"],
            0,
            stdout=self.successes().replace(b"Succeeded!", b"Failed!", 1),
        )
        self.assertEqual(result.returncode, 0)
        with self.assertRaisesRegex(ValueError, "diagnostic/result"):
            oracle.validate_base_results(result.stdout)

    def test_missing_result_rejected(self):
        with self.assertRaisesRegex(ValueError, "exactly the seven"):
            oracle.validate_base_results(b"\n".join(self.successes().splitlines()[:-1]))

    def test_allocation_failure_with_exit_zero_rejected(self):
        for allocation in ["request", "expected", "response"]:
            result = subprocess.CompletedProcess(
                ["test_base"],
                0,
                stdout=self.successes()
                + f"Failed to allocate {allocation} message\n".encode(),
            )
            self.assertEqual(result.returncode, 0)
            with self.assertRaisesRegex(ValueError, "diagnostic/result"):
                oracle.validate_base_results(result.stdout)

    def test_skip_and_initialization_diagnostics_rejected(self):
        for diagnostic in [
            "Skipped test",
            "Failed to initialize test",
            "context not initialized!",
            "Invalid test scenario",
        ]:
            with self.assertRaisesRegex(ValueError, "diagnostic/result"):
                oracle.validate_base_results(self.successes() + diagnostic.encode())

    def test_duplicate_result_rejected(self):
        duplicate = f"{oracle.BASE_TEST_NAMES[0]} : Succeeded!\n".encode()
        with self.assertRaisesRegex(ValueError, "exactly the seven"):
            oracle.validate_base_results(self.successes() + duplicate)


class Tools(unittest.TestCase):
    def test_six_integrated_elfs(self):
        for image in ["k1", "k3-1", "k3-0-experimental"]:
            for profile in ["debug", "release"]:
                result = elf.validate(
                    ROOT / "target/integration" / f"{image}-{profile}.elf", image
                )
                self.assertIn("PASS", result)

    def test_corrupt_entry_and_resource_rejected(self):
        original = (ROOT / "target/integration/k3-1-release.elf").read_bytes()
        changed = bytearray(original)
        struct.pack_into("<Q", changed, 24, 0x800000)
        path = ROOT / "target/integration/corrupt-entry.elf"
        path.write_bytes(changed)
        with self.assertRaisesRegex(ValueError, "entry"):
            elf.validate(path, "k3-1")
        changed = bytearray(original)
        fixture = (ROOT / "spacemit-ipc/tests/fixtures/resource-k3.bin").read_bytes()
        index = original.index(fixture)
        changed[index] ^= 1
        path = ROOT / "target/integration/corrupt-resource.elf"
        path.write_bytes(changed)
        with self.assertRaisesRegex(ValueError, "resource bytes"):
            elf.validate(path, "k3-1")

    def test_production_fit_always_refuses_absent_contract(self):
        with self.assertRaisesRegex(ValueError, "deployment blocked"):
            fit.package("not-a-vendor-image", "not-a-board-image", "do-not-write.itb")
        self.assertFalse((ROOT / "do-not-write.itb").exists())

    def test_physical_template_exposes_cache_address_and_pm_gaps(self):
        config = json.loads((ROOT / "docs/physical-contract.template.json").read_text())
        errors = preflight.missing_inputs(config)
        self.assertIn("missing noncacheable_mapping_proof", errors)
        self.assertIn("missing resource_and_rings_and_buffers_three_views", errors)
        self.assertIn("missing pm_paths_disabled_review", errors)
        self.assertIn("missing pinned vendor_core0", errors)

    def test_structural_fit_reproducible_and_payload_validated(self):
        core0 = ROOT / "target/integration/k3-0-experimental-release.elf"
        core1 = ROOT / "target/integration/k3-1-release.elf"
        outputs = [
            ROOT / "target/integration/structural-test-1.itb",
            ROOT / "target/integration/structural-test-2.itb",
        ]
        for output in outputs:
            fit.package(core0, core1, output, software_fixture=True)
        self.assertEqual(outputs[0].read_bytes(), outputs[1].read_bytes())
        props = fit.nodes(outputs[0].read_bytes())
        self.assertIn(b"NON-DEPLOYABLE", props[("", "description")])
        self.assertEqual(props[("/images/rcpu1-fw", "data")], core1.read_bytes())
        corrupt = bytearray(outputs[0].read_bytes())
        corrupt[:4] = bytes(4)
        with self.assertRaisesRegex(ValueError, "FDT header"):
            fit.nodes(corrupt)


if __name__ == "__main__":
    unittest.main(verbosity=2)
