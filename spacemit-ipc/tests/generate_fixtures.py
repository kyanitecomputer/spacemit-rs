#!/usr/bin/env python3
"""Compile layouts/initializer extracted verbatim from pinned ESOS, not Rust.
Usage: python3 spacemit-ipc/tests/generate_fixtures.py /tmp/spacemit-research/esos-full
The generated fixture C is temporary; ESOS source is not vendored here.
"""
import hashlib
import pathlib
import re
import subprocess
import sys
import tempfile

root = pathlib.Path(sys.argv[1])
out = pathlib.Path(__file__).parent / "fixtures"
out.mkdir(exist_ok=True)
openamp = root / "components/openamp/src/lib"

# These hashes pin the exact inputs used at ESOS e0b8d955bdc84957da3b7bba8c89e35ee0d27c2b.
inputs = {
    "bsp/spacemit/drivers/rproc/spacemit-rproc.c": "7bd65b16cc96d6a5f03a9ea431c8cb8a5f73e26260bb549723b8ab57e902b4ce",
    "bsp/spacemit/drivers/rproc/spacemit_rproc.h": "216cc517d8d27772b1e661d8872551f2bc72b1e34043971bc82a1ce9153c21b3",
    "components/openamp/src/lib/include/openamp/remoteproc.h": "b7f92e13712f26bdebd550dcb46fd784a56d645db87d9faeb8def5721a7fccf7",
    "components/openamp/src/lib/include/openamp/virtio_ring.h": "e09968bd2b6aede69254c838b95e0eda9a917310e6ffc6616920be54cd45b751",
    "components/openamp/src/lib/rpmsg/rpmsg_internal.h": "e3e68bdac22581d76911560d67093a2ba78178dba649fbb6e5ad0ae1d53d8e55",
}
for path, expected in inputs.items():
    if hashlib.sha256((root / path).read_bytes()).hexdigest() != expected:
        raise RuntimeError(f"source pin mismatch: {path}")

def struct(path, name):
    source = path.read_text()
    match = re.search(r"struct " + name + r" \{.*?\}[^;]*;", source, re.S)
    if not match:
        raise RuntimeError(name)
    return match.group()

remote = root / "bsp/spacemit/drivers/rproc"
rproc = (remote / "spacemit-rproc.c").read_text()
initializer = rproc[rproc.index("struct remote_resource_table __resource resources"):]
initializer = initializer[:initializer.index("\n};")+3]
base = """
#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
typedef uint32_t rt_uint32_t;
#define METAL_PACKED_END __attribute__((packed))
#define NO_RESOURCE_ENTRIES 8
#define RPMSG_NAME_SIZE 32
#define RSC_VDEV 3
#define FW_RSC_U32_ADDR_ANY 0xffffffffu
#define VIRTIO_ID_RPMSG_ 7
#define VIRTIO_RPMSG_F_NS 0
#define VIRTIO_F_ACCESS_PLATFORM 1
#define NUM_VRINGS 2
#define VRING_ALIGN 0x1000
#define RING_TX FW_RSC_U32_ADDR_ANY
#define RING_RX FW_RSC_U32_ADDR_ANY
#define VRING_SIZE 256
#define NUM_TABLE_ENTRIES 1
#define __resource
"""
base += struct(openamp / "include/openamp/remoteproc.h", "fw_rsc_vdev_vring")
base += struct(openamp / "include/openamp/remoteproc.h", "fw_rsc_vdev")
base += struct(remote / "spacemit_rproc.h", "remote_resource_table")
base += struct(openamp / "rpmsg/rpmsg_internal.h", "rpmsg_hdr")
base += struct(openamp / "rpmsg/rpmsg_internal.h", "rpmsg_ns_msg")
base += "\n#define METAL_PACKED_BEGIN\n"
base += (openamp / "include/openamp/virtio_ring.h").read_text().replace("#include <metal/compiler.h>", "")
base += initializer
base += """
_Static_assert(sizeof(struct remote_resource_table)==256, "resource size");
_Static_assert(offsetof(struct remote_resource_table,rpmsg_vdev)==48, "vdev offset");
_Static_assert(sizeof(struct vring_desc)==16, "descriptor size");
static void dump(const char *path, const void *data, size_t size) {
    FILE *f=fopen(path,"wb");
    if(!f || fwrite(data,1,size,f)!=size || fclose(f)) __builtin_trap();
}
int main(int argc, char **argv) {
    uint16_t endian=1;
    if (*(uint8_t*)&endian!=1 || argc!=2) return 1;
    dump(argv[1],resources,sizeof(resources));
    struct rpmsg_hdr hdr={1024,53,0,40,0};
    struct rpmsg_ns_msg ns={"rust-echo",1024,0};
    struct vring_desc desc={0x100409000ull,512,2,255};
    dump("header.bin",&hdr,sizeof(hdr));
    dump("ns.bin",&ns,sizeof(ns));
    dump("descriptor.bin",&desc,sizeof(desc));
    uint8_t storage[16384] __attribute__((aligned(4096)));
    struct vring ring;
    vring_init(&ring,256,storage,4096);
    uint32_t layout[]={vring_size(256,4096),
        (uint8_t*)ring.avail-storage, (uint8_t*)ring.used-storage};
    dump("ring-layout.bin",layout,sizeof(layout));
}
"""
with tempfile.TemporaryDirectory() as tmp:
    c = pathlib.Path(tmp) / "fixtures.c"
    exe = pathlib.Path(tmp) / "fixtures"
    c.write_text(base)
    for variant in ["K1", "K3"]:
        define = "SOC_SPACEMIT_K1_X" if variant == "K1" else "SOC_SPACEMIT_K3"
        subprocess.run(["gcc", "-std=c11", "-Wall", "-Wextra", "-Werror", f"-D{define}", str(c), "-o", str(exe)], check=True)
        subprocess.run([str(exe), f"resource-{variant.lower()}.bin"], cwd=out, check=True)
print("Generated C fixtures from", root)
