//! Software host/device request-response simulator using the REAL integration
//! Echo loop and volatile callbacks. Not physical cache or Linux emulation.
use spacemit_firmware::{
    Echo, UnsupportedPlatform,
    io::{NoncacheableCache, NoncacheableIo},
};
use spacemit_ipc::{wire::*, *};
use spacemit_rpmi::{
    Identity, Server,
    transport::{Layout, MappedMemory, Queue, Transport},
};
use zerocopy::{FromBytes, IntoBytes};

#[repr(C, align(4096))]
struct Memory([u8; 0xc000]);
fn put16(m: &mut Memory, offset: usize, value: u16) {
    m.0[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}
fn descriptor(m: &mut Memory, queue: usize, id: usize, offset: usize, flags: u16) {
    let descriptor = Descriptor {
        addr: (offset as u64).into(),
        len: 512.into(),
        flags: flags.into(),
        next: 0.into(),
    };
    m.0[queue * 0x4000 + id * 16..queue * 0x4000 + id * 16 + 16]
        .copy_from_slice(descriptor.as_bytes());
}
fn offer(m: &mut Memory, queue: usize, index: u16, id: u16) {
    put16(
        m,
        queue * 0x4000 + AVAIL_OFFSET + 4 + index as usize % 256 * 2,
        id,
    );
    put16(m, queue * 0x4000 + AVAIL_OFFSET + 2, index + 1);
}
fn request(m: &mut Memory, payload: &[u8]) {
    let header = RpmsgHeader {
        src: 4096.into(),
        dst: 1024.into(),
        reserved: 0.into(),
        len: (payload.len() as u16).into(),
        flags: 0.into(),
    };
    m.0[0xa000..0xa010].copy_from_slice(header.as_bytes());
    m.0[0xa010..0xa010 + payload.len()].copy_from_slice(payload);
}
fn setup(m: &mut Memory, variant: Variant) -> Config {
    let mut table = ResourceTable::vendor(variant);
    table.vdev.negotiated_features.set(1);
    table.vdev.status = 7;
    table.vrings[0].da.set(0);
    table.vrings[1].da.set(0x4000);
    table.vrings[0].notify_id.set(19);
    table.vrings[1].notify_id.set(23);
    m.0[0x8000..0x8100].copy_from_slice(table.as_bytes());
    let base = m.0.as_mut_ptr() as usize as u64;
    let region =
        |offset: u64, len| Region::new(offset, 0x2_0000_0000 + offset, base + offset, len).unwrap();
    Config {
        resource: region(0x8000, 256),
        rings: [region(0, 0x4000), region(0x4000, 0x4000)],
        buffers: region(0x9000, 0x3000),
    }
}

#[test]
fn k1_and_k3_name_service_echo_backpressure_and_pm_rejection() {
    for variant in [Variant::K1, Variant::K3] {
        let mut m = Box::new(Memory([0; 0xc000]));
        let config = setup(&mut m, variant);
        let mut kicks = Vec::new();
        let mut io = unsafe {
            NoncacheableIo::new(
                [
                    config.resource,
                    config.rings[0],
                    config.rings[1],
                    config.buffers,
                ],
                |id| kicks.push(id),
            )
        };
        descriptor(&mut m, 0, 0, 0x9000, 2);
        offer(&mut m, 0, 0, 0);
        let mut echo = Echo::new(config, &mut io).unwrap();
        echo.poll(&mut io).unwrap();
        let header = RpmsgHeader::read_from_bytes(&m.0[0x9000..0x9010]).unwrap();
        assert_eq!(header.dst.get(), 53);
        let ns = NameService::read_from_bytes(&m.0[0x9010..0x9038]).unwrap();
        assert_eq!(ns.addr.get(), 1024);
        assert_eq!(&ns.name[..9], b"rust-echo");
        descriptor(&mut m, 1, 0, 0xa000, 0);
        request(&mut m, b"hello-linux");
        offer(&mut m, 1, 0, 0);
        echo.poll(&mut io).unwrap(); // request copied, no TX buffer yet
        assert_eq!(
            u16::from_le_bytes(
                m.0[0x4000 + USED_OFFSET + 2..0x4000 + USED_OFFSET + 4]
                    .try_into()
                    .unwrap()
            ),
            1
        );
        m.0[0xa010..0xa01b].fill(b'!'); // host reuses returned buffer
        descriptor(&mut m, 0, 1, 0x9400, 2);
        offer(&mut m, 0, 1, 1);
        echo.poll(&mut io).unwrap();
        let response = RpmsgHeader::read_from_bytes(&m.0[0x9400..0x9410]).unwrap();
        assert_eq!((response.src.get(), response.dst.get()), (1024, 4096));
        assert_eq!(&m.0[0x9410..0x941b], b"hello-linux");
        // Never acknowledge Linux PM words, even when sent to the echo address.
        for (index, payload) in [b"pwr_management".as_slice(), b"$"].into_iter().enumerate() {
            request(&mut m, payload);
            offer(&mut m, 1, index as u16 + 1, 0);
            echo.poll(&mut io).unwrap();
        }
        assert_eq!(&m.0[0x8008..0x8010], &[0; 8]);
        assert_eq!(
            u16::from_le_bytes(m.0[USED_OFFSET + 2..USED_OFFSET + 4].try_into().unwrap()),
            2
        );
        assert!(kicks.contains(&19));
        assert!(kicks.contains(&23));
    }
}

#[repr(C, align(256))]
struct RpmMemory([u8; 16384]);
#[test]
fn integrated_rpmi_mapped_queue_matches_all_seven_c_oracle_responses() {
    let mut m = Box::new(RpmMemory([0; 16384]));
    let pointer = m.0.as_mut_ptr();
    let memory = unsafe { MappedMemory::new(pointer, 16384, NoncacheableCache::new()) }.unwrap();
    let mut remote = Transport::new(memory, Layout::new(256, 4096, 4096, 16384).unwrap()).unwrap();
    remote.initialize().unwrap();
    let host_memory =
        unsafe { MappedMemory::new(pointer, 16384, NoncacheableCache::new()) }.unwrap();
    let mut host =
        Transport::new(host_memory, Layout::new(256, 4096, 4096, 16384).unwrap()).unwrap();
    let identity = Identity {
        implementation_id: 0,
        implementation_version: 1,
        platform_info: b"",
        machine_mode: true,
    };
    let mut server = Server::<_, 256>::new(identity, UnsupportedPlatform).unwrap();
    fn bytes(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }
    for line in include_str!("../../spacemit-rpmi/tests/fixtures/base.jsonl").lines() {
        let fixture: serde_json::Value = serde_json::from_str(line).unwrap();
        let request = bytes(fixture["request"].as_str().unwrap());
        let expected = bytes(fixture["response"].as_str().unwrap());
        let mut slot = [0; 256];
        slot[..request.len()].copy_from_slice(&request);
        host.enqueue(Queue::A2pRequest, &slot).unwrap();
        assert_eq!(server.poll(&mut remote, 13).unwrap().acknowledged, 1);
        host.dequeue(Queue::P2aAcknowledgement, &mut slot).unwrap();
        assert_eq!(&slot[..expected.len()], expected);
    }
    // Physical groups remain unavailable and a normal request gets NOTSUPP.
    let mut slot = [0; 256];
    slot[..8].copy_from_slice(&[5, 0, 6, 0, 0, 0, 7, 0]);
    host.enqueue(Queue::A2pRequest, &slot).unwrap();
    server.poll(&mut remote, 13).unwrap();
    host.dequeue(Queue::P2aAcknowledgement, &mut slot).unwrap();
    assert_eq!(i32::from_le_bytes(slot[8..12].try_into().unwrap()), -2);
}

#[test]
fn shipped_and_synthetic_contracts_cannot_authorize_peripherals() {
    use spacemit_firmware::contract::{Contract, MAGIC, REQUIRED_PROOFS};
    let mut contract = Contract::ABSENT;
    assert!(contract.validate_physical(2, 1, 0x100800000).is_err());
    contract.magic.set(MAGIC);
    contract.version.set(1);
    contract.kind.set(1);
    contract.image.set(2);
    contract.proofs.set(REQUIRED_PROOFS);
    assert!(contract.validate_physical(2, 1, 0x100800000).is_err());
}

#[test]
fn concrete_adapter_rejects_forged_views_and_misaligned_indices() {
    let mut m = Box::new(Memory([0; 0xc000]));
    let config = setup(&mut m, Variant::K3);
    let mut io = unsafe {
        NoncacheableIo::new(
            [
                config.resource,
                config.rings[0],
                config.rings[1],
                config.buffers,
            ],
            |_| {},
        )
    };
    let access = config.rings[0].translate(1, 2).unwrap();
    assert_eq!(io.load_le16(access), Err(Error::Region));
    let mut forged = config.resource.translate(0x8000, 4).unwrap();
    forged.remote += 16;
    assert_eq!(io.write(forged, &[1; 4]), Err(Error::Region));
}
