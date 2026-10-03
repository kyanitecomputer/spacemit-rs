//! Little-endian wire definitions, independent of native pointer size.
use zerocopy::byteorder::{LE, U16, U32, U64};
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned};

pub const ENTRIES: usize = 256;
pub const ALIGN: u32 = 4096;
pub const ADDR_ANY: u32 = u32::MAX;
pub const NS_ADDR: u32 = 53;
pub const HEADER_SIZE: usize = 16;
pub const BUFFER_SIZE: usize = 512;
pub const MAX_PAYLOAD: usize = BUFFER_SIZE - HEADER_SIZE;

#[derive(Clone, Copy, Debug, FromBytes, IntoBytes, KnownLayout, Immutable, Unaligned)]
#[repr(C)]
pub struct Descriptor {
    pub addr: U64<LE>,
    pub len: U32<LE>,
    pub flags: U16<LE>,
    pub next: U16<LE>,
}

#[derive(Clone, Copy, Debug, FromBytes, IntoBytes, KnownLayout, Immutable, Unaligned)]
#[repr(C)]
pub struct UsedElement {
    pub id: U32<LE>,
    pub len: U32<LE>,
}

#[derive(Clone, Copy, Debug, FromBytes, IntoBytes, KnownLayout, Immutable, Unaligned)]
#[repr(C)]
pub struct RpmsgHeader {
    pub src: U32<LE>,
    pub dst: U32<LE>,
    pub reserved: U32<LE>,
    pub len: U16<LE>,
    pub flags: U16<LE>,
}

#[derive(Clone, Copy, Debug, FromBytes, IntoBytes, KnownLayout, Immutable, Unaligned)]
#[repr(C)]
pub struct NameService {
    pub name: [u8; 32],
    pub addr: U32<LE>,
    pub flags: U32<LE>,
}

#[derive(Clone, Copy, Debug, FromBytes, IntoBytes, KnownLayout, Immutable, Unaligned)]
#[repr(C)]
pub struct Vdev {
    pub kind: U32<LE>,
    pub id: U32<LE>,
    pub notify_id: U32<LE>,
    pub device_features: U32<LE>,
    pub negotiated_features: U32<LE>,
    pub config_len: U32<LE>,
    pub status: u8,
    pub num_vrings: u8,
    pub reserved: [u8; 2],
}

#[derive(Clone, Copy, Debug, FromBytes, IntoBytes, KnownLayout, Immutable, Unaligned)]
#[repr(C)]
pub struct VringResource {
    pub da: U32<LE>,
    pub align: U32<LE>,
    pub num: U32<LE>,
    pub notify_id: U32<LE>,
    pub reserved: U32<LE>,
}

/// Matches spacemit_rproc.h: eight offset slots, packed fields, aligned(0x100).
/// Explicit tail bytes let zerocopy prove that there is no implicit padding.
#[derive(Clone, Copy, Debug, FromBytes, IntoBytes, KnownLayout, Immutable)]
#[repr(C, align(256))]
pub struct ResourceTable {
    pub version: U32<LE>,
    pub num: U32<LE>,
    pub reserved: [U32<LE>; 2],
    pub offsets: [U32<LE>; 8],
    pub vdev: Vdev,
    pub vrings: [VringResource; 2],
    pub tail: [u8; 140],
}

#[derive(Clone, Copy, Debug)]
pub enum Variant {
    K1,
    K3,
}

impl ResourceTable {
    /// Initial C-compatible ELF image. Linux must patch DA/features/status before use.
    /// K1's initial gfeatures=2 reproduces C, not a negotiated supported feature.
    pub const fn vendor(variant: Variant) -> Self {
        let zero = U32::new(0);
        Self {
            version: U32::new(1),
            num: U32::new(1),
            reserved: [zero; 2],
            offsets: [U32::new(48), zero, zero, zero, zero, zero, zero, zero],
            vdev: Vdev {
                kind: U32::new(3),
                id: U32::new(7),
                notify_id: zero,
                device_features: U32::new(1),
                negotiated_features: U32::new(match variant {
                    Variant::K1 => 2,
                    Variant::K3 => 0,
                }),
                config_len: zero,
                status: 0,
                num_vrings: 2,
                reserved: [0; 2],
            },
            vrings: [
                VringResource {
                    da: U32::new(ADDR_ANY),
                    align: U32::new(ALIGN),
                    num: U32::new(256),
                    notify_id: zero,
                    reserved: zero,
                },
                VringResource {
                    da: U32::new(ADDR_ANY),
                    align: U32::new(ALIGN),
                    num: U32::new(256),
                    notify_id: U32::new(1),
                    reserved: zero,
                },
            ],
            tail: [0; 140],
        }
    }
}

/// Opt-in writable ELF resource object. Keep it with KEEP(*(.resource_table)) in
/// a reserved, host-writable linker region. Read via transport callbacks; never
/// create Rust references while Linux may patch the object.
#[macro_export]
macro_rules! resource_table {
    ($visibility:vis $name:ident, $variant:expr) => {
        #[used]
        #[unsafe(link_section = ".resource_table")]
        $visibility static mut $name: $crate::wire::ResourceTable =
            $crate::wire::ResourceTable::vendor($variant);
    };
}
