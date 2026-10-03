//! Local integration configuration, not a vendor shared ABI. The shipped zero
//! object is deliberately invalid. Software fixtures cannot authorize MMIO.
use spacemit_ipc::{Config, Error, RING_SIZE, Region};
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout, little_endian::U64};

pub const MAGIC: u64 = 0x5350_4143_454d_4954;
/// Board/DT/host matching, exclusive MMIO ownership, noncacheable shared views,
/// inherited clock/pins, IRQ/threshold routing, disabled host PM, stopped peer,
/// and core1 RPMI disabled (or all core0 lab management consumers disabled).
/// Bits 0..7 correspond to that list in order. These are attestations, not proof.
pub const REQUIRED_PROOFS: u64 = 0xff;
#[derive(Clone, Copy, FromBytes, IntoBytes, Immutable, KnownLayout)]
#[repr(C)]
pub struct Mapping {
    pub wire: U64,
    pub host: U64,
    pub remote: U64,
    pub len: U64,
}
impl Mapping {
    fn region(self) -> Result<Region, Error> {
        Region::new(
            self.wire.get(),
            self.host.get(),
            self.remote.get(),
            usize::try_from(self.len.get()).map_err(|_| Error::Region)?,
        )
    }
    fn valid(self, alignment: u64, minimum: u64, width: u32) -> bool {
        self.len.get() >= minimum
            && self.len.get()
                <= if width == 32 {
                    i32::MAX as u64
                } else {
                    i64::MAX as u64
                }
            && [self.wire.get(), self.host.get(), self.remote.get()]
                .iter()
                .all(|base| {
                    *base != 0
                        && base % alignment == 0
                        && base.checked_add(self.len.get()).is_some()
                })
            && (width == 64
                || self
                    .remote
                    .get()
                    .checked_add(self.len.get())
                    .is_some_and(|end| end <= 1u64 << 32))
    }
}
#[derive(Clone, Copy, FromBytes, IntoBytes, Immutable, KnownLayout)]
#[repr(C)]
pub struct Contract {
    pub magic: U64,
    pub version: U64,
    /// 1 = synthetic software fixture, 2 = separately reviewed physical inputs.
    pub kind: U64,
    /// 1 = K1, 2 = K3 core1 mixed, 3 = experimental core0 (never ready).
    pub image: U64,
    pub proofs: U64,
    pub entry: U64,
    pub hart: U64,
    pub timer_hz: U64,
    pub uart_hz: U64,
    pub mailbox_irq: U64,
    /// Exact vendor board rcpu-communicate setting, not guessed from hart ID.
    pub mailbox_user: U64,
    pub notify_ids: [U64; 2],
    /// Resource view and two rings plus DMA buffers. All three views explicit.
    pub regions: [Mapping; 4],
    pub rpmi: Mapping,
    /// External DTB supplied and hashed by host preflight, never embedded at a
    /// contradictory vendor .dtb_table location. Revision binding is mandatory.
    pub dtb: Mapping,
    pub board_sha256: [u8; 32],
    pub dtb_sha256: [u8; 32],
    pub host_sha256: [u8; 32],
}
impl Contract {
    pub const ABSENT: Self = Self {
        magic: U64::new(0),
        version: U64::new(0),
        kind: U64::new(0),
        image: U64::new(0),
        proofs: U64::new(0),
        entry: U64::new(0),
        hart: U64::new(0),
        timer_hz: U64::new(0),
        uart_hz: U64::new(0),
        mailbox_irq: U64::new(0),
        mailbox_user: U64::new(0),
        notify_ids: [U64::new(0); 2],
        regions: [Mapping {
            wire: U64::new(0),
            host: U64::new(0),
            remote: U64::new(0),
            len: U64::new(0),
        }; 4],
        rpmi: Mapping {
            wire: U64::new(0),
            host: U64::new(0),
            remote: U64::new(0),
            len: U64::new(0),
        },
        dtb: Mapping {
            wire: U64::new(0),
            host: U64::new(0),
            remote: U64::new(0),
            len: U64::new(0),
        },
        board_sha256: [0; 32],
        dtb_sha256: [0; 32],
        host_sha256: [0; 32],
    };
    /// Structural validation is NOT evidence that proof flags are true. Only a
    /// reviewed board adapter may authorize a physical object; none is shipped.
    pub fn validate_physical(self, image: u64, hart: u64, entry: u64) -> Result<Config, Error> {
        let width = if image == 1 { 32 } else { 64 };
        if self.magic.get() != MAGIC
            || self.version.get() != 1
            || self.kind.get() != 2
            || self.image.get() != image
            || !(1..=3).contains(&image)
            || self.hart.get() != hart
            || self.entry.get() != entry
            || !entry.is_multiple_of(4)
            || hart != if image == 2 { 1 } else { 0 }
            || (image == 2 && entry != 0x100800000)
            || (image == 3 && entry != 0x100200000)
            || (image == 1
                && entry
                    .checked_add(0x200000)
                    .is_none_or(|end| end > 1u64 << 32))
            || self.proofs.get() != REQUIRED_PROOFS
            || self.timer_hz.get() != if image == 1 { 131072 } else { 24000000 }
            || self.uart_hz.get() == 0
            || self.uart_hz.get() > u32::MAX as u64
            || self.mailbox_user.get() > 1
            || self.mailbox_irq.get() == 0
            || self.mailbox_irq.get() >= if image == 1 { 69 } else { 128 }
            || self.notify_ids[0] == self.notify_ids[1]
            || self.notify_ids.iter().any(|id| id.get() > u32::MAX as u64)
            || self.board_sha256 == [0; 32]
            || self.dtb_sha256 == [0; 32]
            || self.host_sha256 == [0; 32]
            || !self.dtb.valid(4, 40, width)
            || !self.regions[0].valid(256, 256, width)
            || self.regions[1..3]
                .iter()
                .any(|m| !m.valid(4096, RING_SIZE as u64, width) || m.wire.get() > u32::MAX as u64)
            || !self.regions[3].valid(4, 1024, width)
            || (image == 3
                && (!self.rpmi.valid(256, 16384, width)
                    || self.rpmi.remote.get() != 0x100e00000
                    || self.rpmi.len.get() != 16384))
        {
            return Err(Error::Region);
        }
        // Reject cross-view aliases, image/stack/resource overlap and DTB/RPMI
        // collision before a single shared-memory read or peripheral access.
        let image_end = entry.checked_add(0x200000).ok_or(Error::Region)?;
        let mappings = [
            self.regions[0],
            self.regions[1],
            self.regions[2],
            self.regions[3],
            self.dtb,
            self.rpmi,
        ];
        let count = if image == 3 { 6 } else { 5 };
        for i in 0..count {
            let m = mappings[i];
            if m.remote.get() < image_end && entry < m.remote.get() + m.len.get() {
                return Err(Error::Overlap);
            }
            for old in &mappings[..i] {
                for (a, b) in [
                    (m.wire.get(), old.wire.get()),
                    (m.host.get(), old.host.get()),
                    (m.remote.get(), old.remote.get()),
                ] {
                    if a < b + old.len.get() && b < a + m.len.get() {
                        return Err(Error::Overlap);
                    }
                }
            }
        }
        let resource = match image {
            1 => 0x302fc000,
            2 => 0x100cfc000,
            _ => 0x1006fc000,
        };
        if mappings[0].remote.get() != resource || mappings[0].len.get() != 256 {
            return Err(Error::Region);
        }
        for mapping in &mappings[1..count] {
            if mapping.remote.get() < resource + 0x4000
                && resource < mapping.remote.get() + mapping.len.get()
            {
                return Err(Error::Overlap);
            }
        }
        Ok(Config {
            resource: mappings[0].region()?,
            rings: [mappings[1].region()?, mappings[2].region()?],
            buffers: mappings[3].region()?,
        })
    }
}
