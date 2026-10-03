//! Hardware truth supplied by the integration, not simulated management state.
use crate::wire::{Group, Status};
pub type Result<T> = core::result::Result<T, Status>;
/// Vendor sentinel for an MSI group without an assigned P2A doorbell MSI.
pub const NO_P2A_MSI: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Resource {
    Clock,
    Voltage,
    DevicePower,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum RateMatch {
    Platform = 0,
    RoundDown = 1,
    RoundUp = 2,
}
#[derive(Clone, Copy, Debug)]
pub struct ResourceAttributes {
    /// Clock: bit 0 linear. Voltage: bit 1 linear, bit 0 changeable. Device power: zero.
    pub flags: u32,
    /// Discrete entries; clock linear must be 3; voltage linear counts triplets.
    pub value_count: u32,
    pub transition_latency: u32,
    pub name: [u8; 16],
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum HartState {
    Started = 0,
    Stopped = 1,
    StartPending = 2,
    StopPending = 3,
    Suspended = 4,
    SuspendPending = 5,
    ResumePending = 6,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Calendar {
    pub year: u32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}
impl Calendar {
    /// Vendor calendar (not Unix time). Calendar convention/ranges are platform-specific.
    pub fn words(self) -> [u32; 6] {
        [
            self.year,
            self.month,
            self.day,
            self.hour,
            self.minute,
            self.second,
        ]
    }
}
#[derive(Clone, Copy, Debug)]
pub struct MsiAttributes {
    pub machine_mode_preferred: bool,
    pub name: [u8; 16],
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MsiTarget {
    pub address: u64,
    pub data: u32,
}

/// Default methods never report physical success. Advertise a group only after its
/// hardware, resource ownership, and ordering are actually implemented. State/rate
/// setters must perform dependency/refcount/voltage sequencing (the vendor C library
/// does this above its low-level callbacks); this crate does not replace PM policy.
pub trait Platform {
    fn group_available(&self, _group: Group) -> bool {
        false
    }
    /// HSM advertisement requires genuine AP-hart enumeration/state/start/stop.
    /// IDs are not required to be contiguous. A nonzero count and valid IDs are
    /// mandatory; start must validate executable address ownership/alignment and
    /// actually perform the board power/reset/entry sequence. Maintain pending
    /// states from real transitions; do not infer success from queuing a request.
    fn hart_count(&mut self) -> Result<u32> {
        Err(Status::NotSupported)
    }
    fn hart_id(&mut self, _index: u32) -> Result<u32> {
        Err(Status::NotSupported)
    }
    fn hart_state(&mut self, _id: u32) -> Result<HartState> {
        Err(Status::NotSupported)
    }
    fn hart_start(&mut self, _id: u32, _address: u64) -> Result<()> {
        Err(Status::NotSupported)
    }
    fn hart_stop(&mut self, _id: u32) -> Result<()> {
        Err(Status::NotSupported)
    }
    fn resource_count(&mut self, _resource: Resource) -> Result<u32> {
        Err(Status::NotSupported)
    }
    fn resource_attributes(&mut self, _resource: Resource, _id: u32) -> Result<ResourceAttributes> {
        Err(Status::NotSupported)
    }
    /// Clock values in Hz; voltage in vendor units. Linear entries are max, min, step.
    /// Voltage linear triplets are indexed as `3 * range + component`.
    fn supported_value(&mut self, _resource: Resource, _id: u32, _index: u32) -> Result<u64> {
        Err(Status::NotSupported)
    }
    fn set_state(&mut self, _resource: Resource, _id: u32, _enabled: bool) -> Result<()> {
        Err(Status::NotSupported)
    }
    fn get_state(&mut self, _resource: Resource, _id: u32) -> Result<bool> {
        Err(Status::NotSupported)
    }
    fn set_value(
        &mut self,
        _resource: Resource,
        _id: u32,
        _value: u64,
        _matching: RateMatch,
    ) -> Result<()> {
        Err(Status::NotSupported)
    }
    fn get_value(&mut self, _resource: Resource, _id: u32) -> Result<u64> {
        Err(Status::NotSupported)
    }
    fn rtc_set(&mut self, _alarm: bool, _time: Calendar) -> Result<()> {
        Err(Status::NotSupported)
    }
    fn rtc_get(&mut self, _alarm: bool) -> Result<Calendar> {
        Err(Status::NotSupported)
    }
    fn rtc_alarm_enabled(&mut self) -> Result<bool> {
        Err(Status::NotSupported)
    }
    fn rtc_set_alarm_enabled(&mut self, _enabled: bool) -> Result<()> {
        Err(Status::NotSupported)
    }
    fn rtc_pending(&mut self) -> Result<bool> {
        Err(Status::NotSupported)
    }
    fn rtc_clear_pending(&mut self) -> Result<()> {
        Err(Status::NotSupported)
    }
    /// Raw event mask (K3 C returns the PMIC status byte), not a boolean.
    fn power_key_pending(&mut self) -> Result<u32> {
        Err(Status::NotSupported)
    }
    fn power_key_clear_pending(&mut self, _mask: u32) -> Result<()> {
        Err(Status::NotSupported)
    }
    /// Return nonzero count and P2A doorbell MSI index (or NO_P2A_MSI).
    /// Maintain pending/enable/target
    /// state and actual delivery in the integration; no synthesized MSI writes here.
    fn msi_info(&mut self) -> Result<(u32, u32)> {
        Err(Status::NotSupported)
    }
    fn msi_attributes(&mut self, _index: u32) -> Result<MsiAttributes> {
        Err(Status::NotSupported)
    }
    fn msi_set_enabled(&mut self, _index: u32, _enabled: bool) -> Result<()> {
        Err(Status::NotSupported)
    }
    /// Bit 0 enabled; bit 1 pending, matching librpmi.h.
    fn msi_state(&mut self, _index: u32) -> Result<u32> {
        Err(Status::NotSupported)
    }
    /// Must validate the entire target against a trusted board allowlist before
    /// recording it or writing it. Never use an AP-supplied arbitrary physical address.
    fn msi_set_target(&mut self, _index: u32, _target: MsiTarget) -> Result<()> {
        Err(Status::NotSupported)
    }
    fn msi_target(&mut self, _index: u32) -> Result<MsiTarget> {
        Err(Status::NotSupported)
    }
    /// Called after publishing a normal ACK with DOORBELL set, only if MSI is
    /// available (same as C). Must fence, inject/mark pending and honor MSI state.
    fn notify_p2a(&mut self) -> Result<()> {
        Err(Status::NotSupported)
    }
}
