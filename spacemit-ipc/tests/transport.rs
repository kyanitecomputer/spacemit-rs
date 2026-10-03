use spacemit_ipc::{wire::*, *};
use zerocopy::{FromBytes, FromZeros, IntoBytes};

const RESOURCE: usize = 0x8000;
const BUFFERS: usize = 0x9000;
const HOST: u64 = 0x2_0000_0000;
const REMOTE: u64 = 0x1_0000_0000;

#[derive(Debug, PartialEq, Eq)]
enum Event {
    Read(usize, usize),
    Write(usize, usize),
    Load16(usize),
    Store16(usize),
    Invalidate(usize, usize),
    Clean(usize, usize),
    Acquire,
    Release,
    FullBarrier,
    Notify(u32),
}
struct Memory {
    bytes: Vec<u8>,
    events: Vec<Event>,
    log: bool,
    fail_write: bool,
}
impl Memory {
    fn new() -> Self {
        Self {
            bytes: vec![0; BUFFERS + 512 * 512],
            events: vec![],
            log: true,
            fail_write: false,
        }
    }
    fn event(&mut self, event: Event) {
        if self.log {
            self.events.push(event);
        }
    }
    fn offset(&self, a: Access) -> usize {
        assert_eq!(a.host, HOST + a.wire);
        assert_eq!(a.remote, REMOTE + a.wire);
        usize::try_from(a.wire).unwrap()
    }
    fn u16(&mut self, offset: usize, value: u16) {
        self.bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
    }
    fn desc(&mut self, q: usize, head: usize, address: usize, len: u32, flags: u16) {
        let desc = Descriptor {
            addr: (address as u64).into(),
            len: len.into(),
            flags: flags.into(),
            next: 0.into(),
        };
        let offset = q * 0x4000 + head * 16;
        self.bytes[offset..offset + 16].copy_from_slice(desc.as_bytes());
    }
    fn offer(&mut self, q: usize, idx: u16, head: u16) {
        let base = q * 0x4000;
        self.u16(base + AVAIL_OFFSET + 4 + idx as usize % ENTRIES * 2, head);
        self.u16(base + AVAIL_OFFSET + 2, idx.wrapping_add(1));
    }
    fn header(&mut self, address: usize, src: u32, dst: u32, payload: &[u8]) {
        let header = RpmsgHeader {
            src: src.into(),
            dst: dst.into(),
            reserved: 0.into(),
            len: (payload.len() as u16).into(),
            flags: 0.into(),
        };
        self.bytes[address..address + 16].copy_from_slice(header.as_bytes());
        self.bytes[address + 16..address + 16 + payload.len()].copy_from_slice(payload);
    }
}
impl TransportIo for Memory {
    fn read(&mut self, a: Access, out: &mut [u8]) -> Result<()> {
        let p = self.offset(a);
        assert_eq!(a.len, out.len());
        self.event(Event::Read(p, a.len));
        out.copy_from_slice(&self.bytes[p..p + a.len]);
        Ok(())
    }
    fn write(&mut self, a: Access, bytes: &[u8]) -> Result<()> {
        let p = self.offset(a);
        assert_eq!(a.len, bytes.len());
        if self.fail_write {
            return Err(Error::Io);
        }
        self.event(Event::Write(p, a.len));
        self.bytes[p..p + a.len].copy_from_slice(bytes);
        Ok(())
    }
    fn load_le16(&mut self, a: Access) -> Result<u16> {
        let p = self.offset(a);
        assert_eq!(a.len, 2);
        assert_eq!(p % 2, 0);
        self.event(Event::Load16(p));
        Ok(u16::from_le_bytes(self.bytes[p..p + 2].try_into().unwrap()))
    }
    fn store_le16(&mut self, a: Access, value: u16) -> Result<()> {
        let p = self.offset(a);
        assert_eq!(a.len, 2);
        assert_eq!(p % 2, 0);
        if self.fail_write {
            return Err(Error::Io);
        }
        self.event(Event::Store16(p));
        self.u16(p, value);
        Ok(())
    }
    fn invalidate(&mut self, a: Access) {
        let p = self.offset(a);
        self.event(Event::Invalidate(p, a.len));
    }
    fn clean(&mut self, a: Access) {
        let p = self.offset(a);
        self.event(Event::Clean(p, a.len));
    }
    fn acquire(&mut self) {
        self.event(Event::Acquire);
    }
    fn release(&mut self) {
        self.event(Event::Release);
    }
    fn full_barrier(&mut self) {
        self.event(Event::FullBarrier);
    }
    fn notify(&mut self, id: u32) {
        self.event(Event::Notify(id));
    }
}
fn region(base: usize, len: usize) -> Region {
    Region::new(base as u64, HOST + base as u64, REMOTE + base as u64, len).unwrap()
}
fn setup() -> (Rpmsg, Memory) {
    let mut memory = Memory::new();
    let mut table = ResourceTable::vendor(Variant::K1);
    table.vdev.negotiated_features.set(1);
    table.vdev.status = 7;
    table.vrings[0].da.set(0);
    table.vrings[1].da.set(0x4000);
    table.vrings[0].notify_id.set(9);
    table.vrings[1].notify_id.set(11);
    memory.bytes[RESOURCE..RESOURCE + 256].copy_from_slice(table.as_bytes());
    let config = config();
    let rpmsg = Rpmsg::new(config, &mut memory).unwrap();
    memory.events.clear();
    (rpmsg, memory)
}
fn config() -> Config {
    Config {
        resource: region(RESOURCE, 256),
        rings: [region(0, 0x4000), region(0x4000, 0x4000)],
        buffers: region(BUFFERS, 512 * 512),
    }
}
fn no_publication(memory: &Memory) {
    assert!(
        !memory
            .events
            .iter()
            .any(|e| matches!(e, Event::Write(..) | Event::Store16(..) | Event::Notify(..)))
    );
}

#[test]
fn c_wire_fixtures_and_layout() {
    assert_eq!(
        ResourceTable::vendor(Variant::K1).as_bytes(),
        include_bytes!("fixtures/resource-k1.bin")
    );
    assert_eq!(
        ResourceTable::vendor(Variant::K3).as_bytes(),
        include_bytes!("fixtures/resource-k3.bin")
    );
    assert_eq!(core::mem::offset_of!(ResourceTable, vdev), 48);
    assert_eq!(core::mem::size_of::<ResourceTable>(), 256);
    assert_eq!(core::mem::align_of::<ResourceTable>(), 256);
    let header = RpmsgHeader {
        src: 1024.into(),
        dst: 53.into(),
        reserved: 0.into(),
        len: 40.into(),
        flags: 0.into(),
    };
    assert_eq!(header.as_bytes(), include_bytes!("fixtures/header.bin"));
    let desc = Descriptor {
        addr: 0x100409000u64.into(),
        len: 512.into(),
        flags: 2.into(),
        next: 255.into(),
    };
    assert_eq!(desc.as_bytes(), include_bytes!("fixtures/descriptor.bin"));
    let layout = include_bytes!("fixtures/ring-layout.bin");
    for (n, expected) in [RING_SIZE, AVAIL_OFFSET, USED_OFFSET]
        .into_iter()
        .enumerate()
    {
        assert_eq!(
            u32::from_le_bytes(layout[n * 4..n * 4 + 4].try_into().unwrap()) as usize,
            expected
        );
    }
    assert_eq!(
        NameService::read_from_bytes(include_bytes!("fixtures/ns.bin"))
            .unwrap()
            .addr
            .get(),
        1024
    );
}

#[test]
fn receive_reply_and_callback_ordering() {
    let (mut rpmsg, mut m) = setup();
    m.desc(1, 255, BUFFERS, 512, 0);
    m.offer(1, 0, 255);
    m.header(BUFFERS, 2048, 1024, b"hello");
    m.desc(0, 0, BUFFERS + 512, 512, 2);
    m.offer(0, 0, 0);
    let mut out = [0; 496];
    let msg = rpmsg.receive(&mut m, &mut out).unwrap();
    assert_eq!(
        msg,
        Message {
            src: 2048,
            dst: 1024,
            len: 5
        }
    );
    assert_eq!(&out[..5], b"hello");
    assert_eq!(
        UsedElement::read_from_bytes(&m.bytes[0x4000 + USED_OFFSET + 4..0x4000 + USED_OFFSET + 12])
            .unwrap()
            .id
            .get(),
        255
    );
    rpmsg
        .reply(
            &mut m,
            Endpoint::new(1024, "rust-echo").unwrap(),
            msg,
            &out[..msg.len],
        )
        .unwrap();
    let hdr = RpmsgHeader::read_from_bytes(&m.bytes[BUFFERS + 512..BUFFERS + 528]).unwrap();
    assert_eq!(
        (hdr.src.get(), hdr.dst.get(), hdr.len.get()),
        (1024, 2048, 5)
    );
    assert_eq!(&m.bytes[BUFFERS + 528..BUFFERS + 533], b"hello");
    for (i, event) in m.events.iter().enumerate() {
        if let Event::Read(p, len) = event {
            assert_eq!(m.events[i - 2], Event::Invalidate(*p, *len));
            assert_eq!(m.events[i - 1], Event::Acquire);
            assert_eq!(m.events[i + 1], Event::Acquire);
        }
        if let Event::Write(p, len) = event {
            assert_eq!(m.events[i + 1], Event::Clean(*p, *len));
        }
        if let Event::Load16(p) = event {
            assert_eq!(m.events[i - 2], Event::Invalidate(*p, 2));
            assert_eq!(m.events[i - 1], Event::Acquire);
            assert_eq!(m.events[i + 1], Event::Acquire);
        }
        if let Event::Store16(p) = event {
            assert_eq!(m.events[i + 1], Event::Clean(*p, 2));
            assert_eq!(m.events[i + 2], Event::FullBarrier);
            let ring_base = p - USED_OFFSET - 2;
            assert_eq!(
                m.events[i + 3],
                Event::Invalidate(ring_base + AVAIL_OFFSET, 2)
            );
        }
    }
    let payload = m
        .events
        .iter()
        .position(|e| *e == Event::Clean(BUFFERS + 528, 5))
        .unwrap();
    let element = m
        .events
        .iter()
        .position(|e| *e == Event::Write(USED_OFFSET + 4, 8))
        .unwrap();
    let idx = m
        .events
        .iter()
        .position(|e| *e == Event::Store16(USED_OFFSET + 2))
        .unwrap();
    let kick = m
        .events
        .iter()
        .position(|e| *e == Event::Notify(9))
        .unwrap();
    assert!(payload < element && element < idx && idx < kick);
    assert_eq!(m.events[idx - 1], Event::Release);
    assert_eq!(m.events[idx + 2], Event::FullBarrier);
    assert!(m.events.contains(&Event::Notify(11)));
}

#[test]
fn ns_announcement_discovery_and_destroy() {
    let (mut rpmsg, mut m) = setup();
    m.desc(0, 0, BUFFERS, 512, 2);
    m.offer(0, 0, 0);
    let endpoint = Endpoint::new(1024, "rust-echo").unwrap();
    rpmsg.announce(&mut m, endpoint, false).unwrap();
    assert_eq!(
        &m.bytes[BUFFERS..BUFFERS + 16],
        include_bytes!("fixtures/header.bin")
    );
    assert_eq!(
        &m.bytes[BUFFERS + 16..BUFFERS + 56],
        include_bytes!("fixtures/ns.bin")
    );
    let msg = Message {
        src: 1024,
        dst: 53,
        len: 40,
    };
    let ns = discovery(msg, &m.bytes[BUFFERS + 16..BUFFERS + 56]).unwrap();
    assert_eq!(&ns.name[..9], b"rust-echo");
    m.offer(0, 1, 0);
    rpmsg.announce(&mut m, endpoint, true).unwrap();
    assert_eq!(m.bytes[BUFFERS + 52], 1);
    let mut bad = NameService::new_zeroed();
    bad.addr.set(1024);
    bad.name.fill(b'x');
    assert_eq!(
        discovery(msg, bad.as_bytes()).unwrap_err(),
        Error::NameService
    );
}

#[test]
fn full_rings_and_u16_wrap() {
    let (mut rpmsg, mut m) = setup();
    m.log = false;
    let rx = BUFFERS + 256 * 512;
    let mut out = [0; 496];
    for head in 0..256 {
        m.desc(0, head, BUFFERS + head * 512, 512, 2);
        m.offer(0, head as u16, head as u16);
        m.desc(1, head, rx + head * 512, 512, 0);
        m.header(rx + head * 512, 2048, 1024, b"x");
        m.offer(1, head as u16, head as u16);
    }
    for _ in 0..256 {
        rpmsg.send(&mut m, 1024, 2048, b"x").unwrap();
        assert_eq!(rpmsg.receive(&mut m, &mut out).unwrap().len, 1);
    }
    assert_eq!(rpmsg.send(&mut m, 1024, 2048, b"x"), Err(Error::NoBuffer));
    assert_eq!(rpmsg.receive(&mut m, &mut out), Err(Error::NoBuffer));
    // Recycle one descriptor through the 65535->0 counter boundary and ring slots.
    for idx in 256..=65536u32 {
        m.offer(0, idx as u16, 0);
        m.offer(1, idx as u16, 0);
        rpmsg.send(&mut m, 1024, 2048, b"x").unwrap();
        rpmsg.receive(&mut m, &mut out).unwrap();
    }
    for base in [0, 0x4000] {
        assert_eq!(
            u16::from_le_bytes(
                m.bytes[base + USED_OFFSET + 2..base + USED_OFFSET + 4]
                    .try_into()
                    .unwrap()
            ),
            1
        );
    }
}

#[test]
fn malformed_descriptor_and_index_attacks() {
    let attacks = [
        (256u16, 512u32, 2u16, BUFFERS, Error::Descriptor),
        (0, 512, 1, BUFFERS, Error::Chain),
        (0, 512, 4, BUFFERS, Error::Chain),
        (0, 512, 0, BUFFERS, Error::Descriptor),
        (0, 512, 8, BUFFERS, Error::Descriptor),
        (0, 15, 2, BUFFERS, Error::Descriptor),
        (0, 513, 2, BUFFERS, Error::Descriptor),
        (0, 512, 2, 0, Error::Region),
        (0, 512, 2, usize::MAX, Error::Region),
        (0, 512, 2, BUFFERS + 512 * 512 - 16, Error::Region),
    ];
    for (head, len, flags, addr, error) in attacks {
        let (mut rpmsg, mut m) = setup();
        m.desc(0, 0, addr, len, flags);
        m.offer(0, 0, head);
        assert_eq!(rpmsg.send(&mut m, 1024, 2048, b"x"), Err(error));
        no_publication(&m);
    }
    let (mut rpmsg, mut m) = setup();
    m.u16(AVAIL_OFFSET + 2, 257);
    assert_eq!(rpmsg.send(&mut m, 1024, 2048, b"x"), Err(Error::Index));
    no_publication(&m);
    let (mut rpmsg, mut m) = setup();
    m.u16(USED_OFFSET + 2, 1);
    assert_eq!(rpmsg.send(&mut m, 1024, 2048, b"x"), Err(Error::Index));
    no_publication(&m);
    let (mut rpmsg, mut m) = setup();
    m.u16(AVAIL_OFFSET, 2);
    assert_eq!(rpmsg.send(&mut m, 1024, 2048, b"x"), Err(Error::Descriptor));
    no_publication(&m);
}

#[test]
fn duplicate_and_overlapping_buffers_across_both_rings() {
    for cross_ring in [false, true] {
        let (mut rpmsg, mut m) = setup();
        m.desc(0, 0, BUFFERS, 512, 2);
        m.offer(0, 0, 0);
        let q = usize::from(cross_ring);
        m.desc(q, 1, BUFFERS + 16, 512, if cross_ring { 0 } else { 2 });
        m.offer(q, if cross_ring { 0 } else { 1 }, 1);
        assert_eq!(rpmsg.send(&mut m, 1024, 2048, b"x"), Err(Error::Overlap));
        no_publication(&m);
    }
    let (mut rpmsg, mut m) = setup();
    m.desc(0, 0, BUFFERS, 512, 2);
    m.offer(0, 0, 0);
    m.offer(0, 1, 0);
    assert_eq!(rpmsg.send(&mut m, 1024, 2048, b"x"), Err(Error::Descriptor));
    no_publication(&m);
}

#[test]
fn receive_length_flags_and_retry_without_consumption() {
    let (mut rpmsg, mut m) = setup();
    m.desc(1, 0, BUFFERS, 32, 0);
    m.offer(1, 0, 0);
    m.header(BUFFERS, 2048, 1024, b"hello");
    assert_eq!(
        rpmsg.receive(&mut m, &mut [0; 4]),
        Err(Error::OutputTooSmall)
    );
    no_publication(&m);
    m.u16(BUFFERS + 12, 17);
    assert_eq!(rpmsg.receive(&mut m, &mut [0; 496]), Err(Error::Header));
    no_publication(&m);
    m.u16(BUFFERS + 12, 5);
    m.u16(BUFFERS + 14, 1);
    assert_eq!(rpmsg.receive(&mut m, &mut [0; 496]), Err(Error::Header));
    no_publication(&m);
    m.u16(BUFFERS + 14, 0);
    assert!(rpmsg.receive(&mut m, &mut [0; 496]).is_ok());
    assert_eq!(rpmsg.receive(&mut m, &mut [0; 496]), Err(Error::NoBuffer));
}

#[test]
fn resource_patching_features_region_bounds_and_reset() {
    let (_, mut m) = setup();
    m.bytes[RESOURCE + 72] = 0;
    assert!(matches!(Rpmsg::new(config(), &mut m), Err(Error::NotReady)));
    m.bytes[RESOURCE + 72] = 7;
    m.bytes[RESOURCE + 64] = 2;
    assert!(matches!(Rpmsg::new(config(), &mut m), Err(Error::Features)));
    m.bytes[RESOURCE + 64] = 1;
    let mut bad = config();
    bad.rings[0] = region(RESOURCE, 0x4000);
    assert!(matches!(Rpmsg::new(bad, &mut m), Err(Error::Overlap)));
    assert!(matches!(Region::new(0, u64::MAX, 0, 2), Err(Error::Region)));
    let region = Region::new(0x40000000, 0x100400000, 0x200400000, 512).unwrap();
    assert_eq!(
        region.translate(0x40000010, 16).unwrap().remote,
        0x200400010
    );
    assert_eq!(region.translate(0x100400000, 16), Err(Error::Region));
    assert_eq!(region.translate(u64::MAX, 16), Err(Error::Region));
    assert_eq!(region.translate(0x400001ff, 2), Err(Error::Region));
    let (mut rpmsg, mut m) = setup();
    m.bytes[RESOURCE + 72] = 0;
    assert_eq!(rpmsg.send(&mut m, 1024, 2048, b"x"), Err(Error::NotReady));
    no_publication(&m);
}

#[test]
fn notification_suppression_io_failure_and_endpoint_limits() {
    let (mut rpmsg, mut m) = setup();
    m.desc(0, 0, BUFFERS, 512, 2);
    m.offer(0, 0, 0);
    m.u16(AVAIL_OFFSET, 1);
    rpmsg.send(&mut m, 1024, 2048, b"x").unwrap();
    assert!(!m.events.iter().any(|e| matches!(e, Event::Notify(_))));
    m.offer(0, 1, 0);
    m.fail_write = true;
    assert_eq!(rpmsg.send(&mut m, 1024, 2048, b"x"), Err(Error::Io));
    m.fail_write = false;
    assert_eq!(rpmsg.send(&mut m, 1024, 2048, b"x"), Err(Error::Stopped));
    assert!(Endpoint::new(53, "echo").is_err());
    assert!(Endpoint::new(1024, "a\0b").is_err());
    assert!(Endpoint::new(1024, "01234567890123456789012345678901").is_err());
    assert_eq!(
        rpmsg.send(&mut m, 1024, 2048, &[0; 497]),
        Err(Error::PayloadTooLarge)
    );
    let endpoint = Endpoint::new(1024, "echo").unwrap();
    assert_eq!(
        rpmsg.reply(
            &mut m,
            endpoint,
            Message {
                src: 2048,
                dst: 1025,
                len: 0
            },
            b"x"
        ),
        Err(Error::Endpoint)
    );
}

#[test]
fn suppression_rearm_model_requires_store_load_barrier() {
    // Uncached, atomic per-location memory: clean/invalidate need not order
    // anything. A firmware release followed by acquire allows the flag load
    // before used.idx is visible. The host properly barriers its rearm store
    // before its used-index recheck. Enumerate every interleaving of these four
    // visibility/observation events, not malicious descriptor mutation.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Step {
        PublishUsed,
        LoadSuppression,
        HostRearm,
        HostRecheck,
    }
    fn missed_notifications(store_load_ordered: bool) -> usize {
        use Step::*;
        let steps = [PublishUsed, LoadSuppression, HostRearm, HostRecheck];
        let mut missed = 0;
        for a in steps {
            for b in steps {
                for c in steps {
                    for d in steps {
                        let order = [a, b, c, d];
                        if order
                            .iter()
                            .enumerate()
                            .any(|(i, step)| order[..i].contains(step))
                        {
                            continue;
                        }
                        let position = |step| order.iter().position(|s| *s == step).unwrap();
                        if position(HostRearm) > position(HostRecheck)
                            || (store_load_ordered
                                && position(PublishUsed) > position(LoadSuppression))
                        {
                            continue;
                        }
                        let mut used = 0;
                        let mut suppression = 1;
                        let mut firmware_flags = 0;
                        let mut host_used = 0;
                        for step in order {
                            match step {
                                PublishUsed => used = 1,
                                LoadSuppression => firmware_flags = suppression,
                                HostRearm => suppression = 0,
                                HostRecheck => host_used = used,
                            }
                        }
                        // Firmware skips the kick and the host sleeps on an old
                        // index despite a completed buffer: the forbidden result.
                        missed += usize::from(firmware_flags == 1 && host_used == 0);
                    }
                }
            }
        }
        missed
    }
    // Negative control: LoadSuppression, HostRearm, HostRecheck, PublishUsed
    // loses the notification when only release/acquire ordering is supplied.
    assert_eq!(missed_notifications(false), 1);
    for q in 0..2 {
        let (mut rpmsg, mut m) = setup();
        m.desc(q, 0, BUFFERS, 512, if q == 0 { 2 } else { 0 });
        m.offer(q, 0, 0);
        m.u16(q * 0x4000 + AVAIL_OFFSET, 1);
        if q == 0 {
            rpmsg.send(&mut m, 1024, 2048, b"x").unwrap();
        } else {
            m.header(BUFFERS, 2048, 1024, b"x");
            rpmsg.receive(&mut m, &mut [0; 496]).unwrap();
        }
        let published = m
            .events
            .iter()
            .position(|event| *event == Event::Store16(q * 0x4000 + USED_OFFSET + 2))
            .unwrap();
        let suppression_load = m.events[published + 1..]
            .iter()
            .position(|event| *event == Event::Load16(q * 0x4000 + AVAIL_OFFSET))
            .unwrap()
            + published
            + 1;
        let store_load_ordered =
            m.events[published + 1..suppression_load].contains(&Event::FullBarrier);
        // Derive the model constraint from actual TX/RX completion callbacks:
        // deleting or moving the production barrier restores the counterexample.
        assert_eq!(missed_notifications(store_load_ordered), 0);
    }
}

spacemit_ipc::resource_table!(pub RESOURCE_OBJECT, Variant::K3);
#[test]
fn static_resource_object_is_aligned() {
    assert_eq!(core::ptr::addr_of_mut!(RESOURCE_OBJECT) as usize % 256, 0);
}
