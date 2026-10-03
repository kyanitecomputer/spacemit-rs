# Physical deployment gate (unresolved)

This delivery is software-validated only. No hardware was used. The customer
end-to-end Linux goal is **not complete**. Shipped binaries halt at the zero
`BOARD_CONTRACT` before MMIO, queue initialization or readiness. The template is
an input inventory, not authorization to set proof flags or patch an ELF.
`tools/preflight.py` rejects missing inputs and still refuses deployment without
an independently reviewed board adapter. No valid physical contract is included.

## Source-derived candidate facts, not a board map

ESOS paths below are relative to the supplied full archive pinned
`e0b8d955bdc84957da3b7bba8c89e35ee0d27c2b`.

| Candidate | Pinned evidence | Limit |
| --- | --- | --- |
| K3 core0 entry `0x100200000`, core1 `0x100800000` | `esos_rt24.its:470-500`, OS0/OS1 `gcc.ld` | ELF64 above4GiB, not VirtIO DA |
| Resource addresses core0 `0x1006fc000`, core1 `0x100cfc000` | `bsp/spacemit/platform/rt24/os{0,1}_rcpu/gcc.ld` | 16KiB reservation; object256 bytes; no DA truncation |
| K3 deb1 core0 RPMI `0x100e00000` | `os0_rcpu/deb1/dts/k3_rt240_deb1.dts:79-83` | Generic `k3.dtsi` instead says `0x100800000`; never use universally |
| RPMI total16KiB, slot256, four4096-byte queues | `bsp/spacemit/platform/rt24/k3.dtsi` RPMI; `components/librpmi/lib/rpmi_transport_shmem.c` | Head+0, tail+256, data+512,14 slots/13 usable, offsets0/0x1000/0x2000/0x3000 |
| K3 mailbox3 `0xcac90c00`, IRQ68 | `k3.dtsi:555-603`; deb1 `mboxes` | Channel0 RPMI,1/2 RPMsg; user selection from `rcpu-communicate`, not hart ID |
| K3 core1 controller banks PLIC`0xe8000000`, CLINT`0xec000000` | `rt24/riscv-plic.h`, `clint.h`: base + hart<<27 | PAC already banks them; confirm actual hart1 |
| RT24 timer24MHz, N308131072Hz | `rt24/spacemit_sdk_soc.h:32`; N308/NMSIS timer constants | Source rates, not physical measurements or UART input clocks |
| K1 resource `0x302fc000`, cold entry from `esos-entry-point` | N308 `gcc.ld`; supplied `k1x-rproc.c:254-273,614-619` | Synthetic test entry0x30800004 is not a board selection; AP DDR remap differs from remote view |
| Core1 ready through core0 boot-entry-low`0xc088007c`; core0 opposite`0xc088008c` | supplied `k3-rproc.c:98-163`; `spacemit-rpmi.c:250-254` | Core0 never ready in native experimental image; loader timeout can still return0 |

Public host observations, not proven deployed matches: U-Boot
`28805afe074715a0ede143d42999ea06bee58fbd` agrees with deb1 RPMI queues;
OpenSBI `742a8aec8662cb60c3ea49bec6dbbadd77ea833d` normally correlates ACKs
by token alone, with20ms timeout and HSM discovery/start consumers. `NO_RX_TOKEN`
adds group/service/type matching as an alternative; expired-token handling and
reuse remain host responsibilities. Linux
`cee9395acd8043be0644b25c34bfa86623f2b935` alone does not establish the requested
matched RPMI deployment. Vendor software-only clock globals are not physical
management evidence.

## Required review inputs

1. Actual board/revision, reserved peripheral ownership against Linux and vendor
   core0, inherited UART clock/pins/baud and timer rate. Explicit IRQ normalization,
   mailbox users/channels, priorities and inherited thresholds. K3 threshold
   manual user1+0x190 conflicts with C RV64+0x1a0; integration never writes it.
2. Matched Linux/OpenSBI/U-Boot source revisions, built host config and actual
   DTBs. Keep vendor core0 management and disable core1 RPMI. Native core0 lab
   would additionally require all AP HSM/clock/voltage/domain/MSI consumers
   disabled; the supplied native core0 never sets loader readiness at all.
3. For each resource/ring/buffer/RPMI/DTB region: explicit wire DA/DMA, AP physical,
   remote CPU address, extent, cache attributes on **both** processors, alias and
   loader carveout evidence. Resource and two rings/buffers must not overlap code,
   stack, resource reservation, one another or DTB/RPMI. Firmware/resource addresses
   remain64-bit; ring DA is independently constrained to32-bit. Never cast/truncate
   a firmware pointer into a DA.
4. Either prove the remote view noncacheable and compatible host policy, or implement
   reviewed synchronous clean/invalidate operations with cache-line isolation and
   full CPU/compiler publication ordering. `rt24/riscv-cache.c` has empty control
   hooks and fence-only DCache hooks; SystemInit's cache CSR clear is commented out.
   That is **not** proof of coherency, noncacheable memory or absent DCache. N308
   uses real NMSIS flush/invalidate with32-byte rounding; copying that range rounding
   blindly can discard peer data. No physical cache adapter is implemented here.
5. Resolve DTB placement: linker constants`0xc087c000`/`0xc0872000` versus vendor FIT
   table beginning`0x100d01000` (core1 DTB recipe`0x100d0d800`). Resolve suspicious
   core1 deb1 `shared_mem_buf_offset=0x40498000`, `shared_mem_size=0x40594000` with
   consumers and host DT. Do not reinterpret them into guessed sensible lengths.
   Integration embeds no `.dtb_table`; any reviewed external DTB needs exact
   SHA-256, FDT header/size and loader-placement agreement.
6. A stopped peer before queue initialization; fresh used indices, approved
   patched notification IDs and reliable mailbox retry/ACK routing. K3's stop,
   reset and is-running stubs do not establish a safe reload/recovery procedure.

Local Contract flags0..7 mean: board/DT/host match, exclusive MMIO ownership,
noncacheable shared mapping, inherited clocks/pins, IRQ/threshold routing,
host PM disabled, peer stopped, core1 RPMI disabled (or all core0 lab management
consumers disabled). Every bit is required; setting bits is not proving them.
Board/DT/host hashes bind inputs, with actual DTB SHA/header checked before MMIO.
No board adapter translating reviewed inputs into a physical object is supplied.
The default zero object and synthetic kind are always rejected.

## Host PM must be disabled, not simulated

K1 Linux under `CONFIG_PM_SLEEP` binds `rcpu-pwr-management-service`, sends
`pwr_management` and later `$`, then waits without timeout for resource reserved
word at byte8. ESOS acknowledges with17 bytes including NUL, coordinates cache,
CSR/controller state, WFI and resume. Rust supplies **none** of that. Merely not
announcing the endpoint is insufficient to make unguarded late PM paths safe.

For initial experiments use a reviewed kernel built without `CONFIG_PM_SLEEP`,
`CONFIG_SUSPEND` and `CONFIG_HIBERNATION` and explicitly avoid remoteproc-dependent
host low-power/inter-core paths. `tools/preflight.py` checks those config exclusions
as a necessary gate, not proof that every out-of-tree host path is safe. Mixed
vendor/Rust K3 PM compatibility is unproved, so disable/avoid it as well. WFI is
not suspend. Echo discards PM words; it never returns PM success or writes table
flags. Reset, suspend/resume, hibernation, DDR retention and ESOS-lite replacement
are unsupported.

## Packaging and remaining physical acceptance

Default deployment direction: **actual matched vendor core0 + Rust core1**, with
the vendor FIT's board DTBs, metadata/data table and loader recipe preserved.
Supply and hash the real vendor core0 ELF and exact recipe/payload set. None was
supplied in this task. `tools/package-fit.py --software-fixture` generates only a
clearly marked structural ELF64 container, omits unresolved board DTBs, uses
uncompressed data/SHA-256 and tests SPL dispatch names. It never creates a
production mixed-image boot configuration; without that flag it refuses.
Synthetic native core0 must not be substituted for vendor management firmware.

Physical acceptance still needs cold boot and cache/traffic traces, correct
UART/timer/IRQ/FIFO behavior, resource patching/NS/echo under Linux, saturation,
malformed-queue containment, wake timing, stack/latency measurement and supported
recovery. Successful real AP HSM, clock/regulator/domain sequencing and PM would
be a separate implementation, not inferred from Base or from loader return0.
