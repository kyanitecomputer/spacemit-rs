//! Structural config regressions only. Nonzero test hashes/attestations are
//! synthetic, and this object is NEVER installed into a firmware image.
use spacemit_firmware::contract::{Contract, MAGIC, Mapping, REQUIRED_PROOFS};
use spacemit_ipc::Error;
fn mapping(wire: u64, host: u64, remote: u64, len: u64) -> Mapping {
    Mapping {
        wire: wire.into(),
        host: host.into(),
        remote: remote.into(),
        len: len.into(),
    }
}
fn structural_example() -> Contract {
    let mut c = Contract::ABSENT;
    c.magic.set(MAGIC);
    c.version.set(1);
    c.kind.set(2);
    c.image.set(2);
    c.proofs.set(REQUIRED_PROOFS);
    c.entry.set(0x100800000);
    c.hart.set(1);
    c.timer_hz.set(24000000);
    c.uart_hz.set(24000000);
    c.mailbox_irq.set(68);
    c.mailbox_user.set(1);
    c.notify_ids[0].set(19);
    c.notify_ids[1].set(23);
    c.board_sha256 = [1; 32];
    c.dtb_sha256 = [2; 32];
    c.host_sha256 = [3; 32];
    c.regions = [
        mapping(0x100cfc000, 0x100cfc000, 0x100cfc000, 256),
        mapping(0x200000, 0x200000000, 0x110000000, 0x4000),
        mapping(0x204000, 0x200004000, 0x110004000, 0x4000),
        mapping(0x300000, 0x200010000, 0x110010000, 0x4000),
    ];
    c.dtb = mapping(0x100d0d800, 0x100d0d800, 0x100d0d800, 256);
    c
}
#[test]
fn explicit_three_views_preserve_64bit_remote_addresses() {
    let c = structural_example();
    let config = c.validate_physical(2, 1, 0x100800000).unwrap();
    assert_eq!(
        config.rings[0].translate(0x200000, 16).unwrap().remote,
        0x110000000
    );
}
#[test]
fn missing_proofs_wrong_clock_irq_host_identity_or_hart_are_rejected() {
    let c = structural_example();
    for field in 0..8 {
        let mut changed = c;
        match field {
            0 => changed.proofs.set(REQUIRED_PROOFS ^ 1),
            1 => changed.timer_hz.set(614400000),
            2 => changed.uart_hz.set(0),
            3 => changed.mailbox_irq.set(128),
            4 => changed.host_sha256 = [0; 32],
            5 => changed.hart.set(0),
            6 => changed.entry.set(0x800000),
            _ => changed.notify_ids[0].set(1u64 << 32),
        }
        assert!(matches!(
            changed.validate_physical(2, 1, 0x100800000),
            Err(Error::Region)
        ));
    }
}
#[test]
fn alias_overflow_image_and_resource_reservation_collisions_are_rejected() {
    let c = structural_example();
    let mut changed = c;
    changed.regions[1].remote.set(0x100800000);
    assert!(matches!(
        changed.validate_physical(2, 1, 0x100800000),
        Err(Error::Overlap)
    ));
    let mut changed = c;
    changed.regions[1].host.set(changed.regions[2].host.get());
    assert!(matches!(
        changed.validate_physical(2, 1, 0x100800000),
        Err(Error::Overlap)
    ));
    let mut changed = c;
    changed.regions[3].remote.set(0x100cfd000);
    assert!(matches!(
        changed.validate_physical(2, 1, 0x100800000),
        Err(Error::Overlap)
    ));
    let mut changed = c;
    changed.regions[1].remote.set(u64::MAX - 0xfff);
    assert!(matches!(
        changed.validate_physical(2, 1, 0x100800000),
        Err(Error::Region)
    ));
    let mut changed = c;
    changed.regions[1].wire.set(0x110000000);
    assert!(matches!(
        changed.validate_physical(2, 1, 0x100800000),
        Err(Error::Region)
    ));
}
