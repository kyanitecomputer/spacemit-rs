//! Wire definitions from pinned ESOS `components/librpmi/include/librpmi.h`.
use zerocopy::byteorder::{LittleEndian, U16, U32};
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned};

pub const HEADER_SIZE: usize = 8;
pub const SPEC_VERSION: u32 = 1 << 16;
pub const MIN_SLOT_SIZE: usize = 64;
pub const DOORBELL: u8 = 8;

#[derive(Clone, Copy, Debug, FromBytes, IntoBytes, KnownLayout, Immutable, Unaligned)]
#[repr(C)]
pub struct Header {
    pub group: U16<LittleEndian>,
    pub service: u8,
    pub flags: u8,
    pub length: U16<LittleEndian>,
    pub token: U16<LittleEndian>,
}
impl Header {
    pub fn new(group: u16, service: u8, flags: u8, length: u16, token: u16) -> Self {
        Self {
            group: U16::new(group),
            service,
            flags,
            length: U16::new(length),
            token: U16::new(token),
        }
    }
    pub fn read(bytes: &[u8]) -> Result<Self, Status> {
        Self::read_from_bytes(bytes.get(..HEADER_SIZE).ok_or(Status::InvalidParameter)?)
            .map_err(|_| Status::InvalidParameter)
    }
    pub fn message_type(self) -> Option<MessageType> {
        match self.flags & 7 {
            0 => Some(MessageType::NormalRequest),
            1 => Some(MessageType::PostedRequest),
            2 => Some(MessageType::Acknowledgement),
            3 => Some(MessageType::Notification),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum MessageType {
    NormalRequest = 0,
    PostedRequest = 1,
    Acknowledgement = 2,
    Notification = 3,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(i32)]
pub enum Status {
    Success = 0,
    Failed = -1,
    NotSupported = -2,
    InvalidParameter = -3,
    Denied = -4,
    InvalidAddress = -5,
    Already = -6,
    Extension = -7,
    HardwareFault = -8,
    Busy = -9,
    InvalidState = -10,
    BadRange = -11,
    Timeout = -12,
    Io = -13,
    NoData = -14,
}
impl Status {
    pub fn wire(self) -> u32 {
        self as i32 as u32
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u16)]
pub enum Group {
    Base = 1,
    SystemMsi = 2,
    SystemReset = 3,
    SystemSuspend = 4,
    Hsm = 5,
    Cppc = 6,
    Voltage = 7,
    Clock = 8,
    DevicePower = 9,
    Performance = 10,
    ManagementMode = 11,
    RasAgent = 12,
    RequestForward = 13,
    Rtc = 14,
    PowerKey = 15,
}
impl Group {
    pub fn from_id(id: u16) -> Option<Self> {
        Some(match id {
            1 => Self::Base,
            2 => Self::SystemMsi,
            3 => Self::SystemReset,
            4 => Self::SystemSuspend,
            5 => Self::Hsm,
            6 => Self::Cppc,
            7 => Self::Voltage,
            8 => Self::Clock,
            9 => Self::DevicePower,
            10 => Self::Performance,
            11 => Self::ManagementMode,
            12 => Self::RasAgent,
            13 => Self::RequestForward,
            14 => Self::Rtc,
            15 => Self::PowerKey,
            _ => return None,
        })
    }
}

/// Service IDs are group-relative. RTC and power-key IDs are SpacemiT fork additions.
pub mod service {
    pub mod base {
        pub const ENABLE_NOTIFICATION: u8 = 1;
        pub const IMPLEMENTATION_VERSION: u8 = 2;
        pub const IMPLEMENTATION_ID: u8 = 3;
        pub const SPEC_VERSION: u8 = 4;
        pub const PLATFORM_INFO: u8 = 5;
        pub const PROBE_GROUP: u8 = 6;
        pub const ATTRIBUTES: u8 = 7;
    }
    pub mod resource {
        pub const ENABLE_NOTIFICATION: u8 = 1;
        pub const COUNT: u8 = 2;
        pub const ATTRIBUTES: u8 = 3;
        pub const SUPPORTED_VALUES: u8 = 4;
        pub const SET_CONFIG: u8 = 5;
        pub const GET_CONFIG: u8 = 6;
        pub const SET_VALUE: u8 = 7;
        pub const GET_VALUE: u8 = 8;
    }
    pub mod device_power {
        pub const SET_STATE: u8 = 4;
        pub const GET_STATE: u8 = 5;
    }
    pub mod msi {
        pub const ATTRIBUTES: u8 = 2;
        pub const MSI_ATTRIBUTES: u8 = 3;
        pub const SET_STATE: u8 = 4;
        pub const GET_STATE: u8 = 5;
        pub const SET_TARGET: u8 = 6;
        pub const GET_TARGET: u8 = 7;
    }
    pub mod rtc {
        pub const SET_TIME: u8 = 2;
        pub const GET_TIME: u8 = 3;
        pub const SET_ALARM: u8 = 4;
        pub const GET_ALARM: u8 = 5;
        pub const GET_ALARM_ENABLE: u8 = 6;
        pub const SET_ALARM_ENABLE: u8 = 7;
        pub const QUERY_PENDING: u8 = 8;
        pub const CLEAR_PENDING: u8 = 9;
    }
    pub mod power_key {
        pub const QUERY_PENDING: u8 = 2;
        pub const CLEAR_PENDING: u8 = 3;
    }
    pub mod reset_suspend {
        pub const ENABLE_NOTIFICATION: u8 = 1;
        pub const ATTRIBUTES: u8 = 2;
        pub const ACTION: u8 = 3;
    }
    pub mod hsm {
        pub const ENABLE_NOTIFICATION: u8 = 1;
        pub const STATUS: u8 = 2;
        pub const HART_LIST: u8 = 3;
        pub const SUSPEND_TYPES: u8 = 4;
        pub const SUSPEND_INFO: u8 = 5;
        pub const START: u8 = 6;
        pub const STOP: u8 = 7;
        pub const SUSPEND: u8 = 8;
    }
    pub mod cppc {
        pub const ENABLE_NOTIFICATION: u8 = 1;
        pub const PROBE_REGISTER: u8 = 2;
        pub const READ_REGISTER: u8 = 3;
        pub const WRITE_REGISTER: u8 = 4;
        pub const FAST_CHANNEL_REGION: u8 = 5;
        pub const FAST_CHANNEL_OFFSET: u8 = 6;
        pub const HART_LIST: u8 = 7;
    }
}

pub(crate) fn word(data: &[u8], index: usize) -> Result<u32, Status> {
    U32::<LittleEndian>::read_from_bytes(
        data.get(index * 4..index * 4 + 4)
            .ok_or(Status::InvalidParameter)?,
    )
    .map(|v| v.get())
    .map_err(|_| Status::InvalidParameter)
}
pub(crate) fn put(data: &mut [u8], index: usize, value: u32) -> Result<(), Status> {
    let dst = data
        .get_mut(index * 4..index * 4 + 4)
        .ok_or(Status::BadRange)?;
    dst.copy_from_slice(U32::<LittleEndian>::new(value).as_bytes());
    Ok(())
}
const _: () = assert!(core::mem::size_of::<Header>() == HEADER_SIZE);
