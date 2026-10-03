use spacemit_ipc::{wire::*, *};
use zerocopy::IntoBytes;

struct TableIo([u8; 256]);
impl TransportIo for TableIo {
    fn read(&mut self, a: Access, out: &mut [u8]) -> Result<()> {
        assert_eq!((a.wire, a.len), (0x8000, 256));
        out.copy_from_slice(&self.0);
        Ok(())
    }
    fn write(&mut self, _: Access, _: &[u8]) -> Result<()> {
        panic!("no publication expected")
    }
    fn load_le16(&mut self, _: Access) -> Result<u16> {
        Ok(0)
    }
    fn store_le16(&mut self, _: Access, _: u16) -> Result<()> {
        panic!("no publication expected")
    }
    fn invalidate(&mut self, _: Access) {}
    fn clean(&mut self, _: Access) {
        panic!("no publication expected")
    }
    fn acquire(&mut self) {}
    fn release(&mut self) {
        panic!("no publication expected")
    }
    fn full_barrier(&mut self) {
        panic!("no publication expected")
    }
    fn notify(&mut self, _: u32) {
        panic!("no notification expected")
    }
}
fn region(base: u64, len: usize) -> Region {
    Region::new(base, 0x100000000 + base, 0x200000000 + base, len).unwrap()
}
fn config() -> Config {
    Config {
        resource: region(0x8000, 256),
        rings: [region(0, 0x4000), region(0x4000, 0x4000)],
        buffers: region(0x9000, 512),
    }
}
fn table() -> ResourceTable {
    let mut t = ResourceTable::vendor(Variant::K1);
    t.vrings[0].da.set(0);
    t.vrings[1].da.set(0x4000);
    t.vdev.status = 7;
    t.vdev.negotiated_features.set(1);
    t
}
fn io(table: ResourceTable) -> TableIo {
    TableIo(table.as_bytes().try_into().unwrap())
}

#[test]
fn unpatched_k1_is_not_ready_and_pm_reserved_word_is_never_acknowledged() {
    assert!(matches!(
        Rpmsg::new(config(), &mut io(ResourceTable::vendor(Variant::K1))),
        Err(Error::NotReady)
    ));
    let mut t = table();
    t.reserved[0].set(1);
    assert!(matches!(
        Rpmsg::new(config(), &mut io(t)),
        Err(Error::Resource)
    ));
    let mut t = table();
    t.reserved[0].set(2);
    assert!(matches!(
        Rpmsg::new(config(), &mut io(t)),
        Err(Error::Resource)
    ));
}

#[test]
fn above_4g_ring_wire_base_is_rejected_not_truncated() {
    let mut c = config();
    c.rings[0] = region(0x100000000, 0x4000);
    assert!(matches!(
        Rpmsg::new(c, &mut io(table())),
        Err(Error::Region)
    ));
    let mut c = config();
    c.rings[0] = Region::new(0, 0x100000000, 0x210000001, 0x4000).unwrap();
    assert!(matches!(
        Rpmsg::new(c, &mut io(table())),
        Err(Error::Region)
    ));
}

#[test]
fn overlapping_views_are_rejected_even_when_wire_regions_are_disjoint() {
    let mut c = config();
    c.buffers = Region::new(0x9000, 0x100008000, 0x200009000, 512).unwrap();
    assert!(matches!(
        Rpmsg::new(c, &mut io(table())),
        Err(Error::Overlap)
    ));
    let mut c = config();
    c.buffers = Region::new(0x9000, 0x100009000, 0x200008000, 512).unwrap();
    assert!(matches!(
        Rpmsg::new(c, &mut io(table())),
        Err(Error::Overlap)
    ));
}

#[test]
fn ns_requires_negotiation_and_notification_ids_must_be_distinct() {
    let mut t = table();
    t.vdev.negotiated_features.set(0);
    let mut io = io(t);
    let mut rpmsg = Rpmsg::new(config(), &mut io).unwrap();
    assert_eq!(
        rpmsg.announce(&mut io, Endpoint::new(1024, "rust-echo").unwrap(), false),
        Err(Error::Features)
    );
    t.vrings[1].notify_id.set(0);
    assert!(matches!(
        Rpmsg::new(config(), &mut TableIo(t.as_bytes().try_into().unwrap())),
        Err(Error::Resource)
    ));
}
