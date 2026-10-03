use crate::{
    platform::*,
    wire::{self, Group, SPEC_VERSION, Status},
};
use wire::{put, word};

/// Explicit implementation identity; no claim to be vendor librpmi (ID 0).
#[derive(Clone, Copy, Debug)]
pub struct Identity<'a> {
    pub implementation_id: u32,
    /// Major in high 16 bits, minor in low 16 bits.
    pub implementation_version: u32,
    pub platform_info: &'a [u8],
    /// Context privilege: HSM is only available in M-mode, matching vendor C.
    pub machine_mode: bool,
}

pub(crate) fn available<P: Platform>(identity: Identity<'_>, platform: &P, group: Group) -> bool {
    match group {
        Group::Base => true,
        Group::Hsm => identity.machine_mode && platform.group_available(group),
        Group::SystemMsi
        | Group::Voltage
        | Group::Clock
        | Group::DevicePower
        | Group::Rtc
        | Group::PowerKey => platform.group_available(group),
        // Reset, suspend, CPPC and unimplemented groups cannot be advertised.
        _ => false,
    }
}

/// Dispatch writes only a bounded payload. Errors become a four-byte status ACK.
pub(crate) fn dispatch<P: Platform>(
    identity: Identity<'_>,
    platform: &mut P,
    group_id: u16,
    service: u8,
    request: &[u8],
    response: &mut [u8],
) -> usize {
    response.fill(0);
    let result = (|| {
        let group = Group::from_id(group_id).ok_or(Status::NotSupported)?;
        if !available(identity, platform, group) {
            return Err(Status::NotSupported);
        }
        put(response, 0, Status::Success.wire())?;
        match group {
            Group::Base => base(identity, platform, service, request, response),
            Group::Clock => resource(platform, Resource::Clock, service, request, response),
            Group::Voltage => resource(platform, Resource::Voltage, service, request, response),
            Group::DevicePower => {
                resource(platform, Resource::DevicePower, service, request, response)
            }
            Group::SystemMsi => msi(platform, service, request, response),
            Group::Hsm => hsm(platform, service, request, response),
            Group::Rtc => rtc(platform, service, request, response),
            Group::PowerKey => {
                if !(2..=3).contains(&service) {
                    return Err(Status::NotSupported);
                }
                let mask = word(request, 0)?;
                match service {
                    2 => {
                        put(response, 0, platform.power_key_pending()?)?;
                        Ok(4)
                    }
                    3 => {
                        platform.power_key_clear_pending(mask)?;
                        Ok(4)
                    }
                    _ => Err(Status::NotSupported),
                }
            }
            _ => Err(Status::NotSupported),
        }
    })();
    match result {
        Ok(len) => len,
        Err(status) => {
            response.fill(0);
            let _ = put(response, 0, status.wire());
            4
        }
    }
}

fn base<P: Platform>(
    identity: Identity<'_>,
    platform: &P,
    service: u8,
    request: &[u8],
    response: &mut [u8],
) -> Result<usize> {
    match service {
        2..=4 => {
            let value = match service {
                2 => identity.implementation_version,
                3 => identity.implementation_id,
                _ => SPEC_VERSION,
            };
            put(response, 1, value)?;
            Ok(8)
        }
        5 => {
            put(response, 1, identity.platform_info.len() as u32)?;
            response
                .get_mut(8..8 + identity.platform_info.len())
                .ok_or(Status::BadRange)?
                .copy_from_slice(identity.platform_info);
            Ok(8 + identity.platform_info.len())
        }
        6 => {
            let id = word(request, 0)?;
            let version = u16::try_from(id)
                .ok()
                .and_then(Group::from_id)
                .filter(|g| available(identity, platform, *g))
                .map_or(0, |_| SPEC_VERSION);
            put(response, 1, version)?;
            Ok(8)
        }
        7 => {
            put(response, 1, if identity.machine_mode { 4 } else { 0 })?;
            Ok(20)
        }
        _ => Err(Status::NotSupported),
    }
}

fn resource<P: Platform>(
    platform: &mut P,
    kind: Resource,
    service: u8,
    request: &[u8],
    response: &mut [u8],
) -> Result<usize> {
    if service == 1 || service == 0 || service > if kind == Resource::DevicePower { 5 } else { 8 } {
        return Err(Status::NotSupported);
    }
    let count = platform.resource_count(kind)?;
    if service == 2 {
        put(response, 1, count)?;
        return Ok(8);
    }
    let id = word(request, 0)?;
    if id >= count {
        return Err(Status::InvalidParameter);
    }
    match service {
        3 => {
            let attrs = platform.resource_attributes(kind, id)?;
            let flags_mask = match kind {
                Resource::Clock => 1,
                Resource::Voltage => 3,
                Resource::DevicePower => 0,
            };
            if attrs.flags & !flags_mask != 0 {
                return Err(Status::Extension);
            }
            put(response, 1, attrs.flags)?;
            let offset = if kind == Resource::DevicePower {
                put(response, 2, attrs.transition_latency)?;
                12
            } else {
                put(response, 2, attrs.value_count)?;
                put(response, 3, attrs.transition_latency)?;
                16
            };
            response
                .get_mut(offset..offset + 16)
                .ok_or(Status::BadRange)?
                .copy_from_slice(&attrs.name);
            Ok(offset + 16)
        }
        4 if kind != Resource::DevicePower => {
            supported(platform, kind, id, word(request, 1)?, response)
        }
        4 | 5 if kind == Resource::DevicePower => {
            if service == 4 {
                platform.set_state(kind, id, word(request, 1)? & 1 != 0)?;
                Ok(4)
            } else {
                put(response, 1, platform.get_state(kind, id)? as u32)?;
                Ok(8)
            }
        }
        5 => {
            platform.set_state(kind, id, word(request, 1)? & 1 != 0)?;
            Ok(4)
        }
        6 => {
            put(response, 1, platform.get_state(kind, id)? as u32)?;
            Ok(8)
        }
        7 => {
            let (value, matching) = if kind == Resource::Clock {
                let matching = match word(request, 1)? & 3 {
                    0 => RateMatch::Platform,
                    1 => RateMatch::RoundDown,
                    2 => RateMatch::RoundUp,
                    _ => return Err(Status::InvalidParameter),
                };
                (
                    word(request, 2)? as u64 | ((word(request, 3)? as u64) << 32),
                    matching,
                )
            } else {
                (word(request, 1)? as u64, RateMatch::Platform)
            };
            if value == 0
                || value
                    == if kind == Resource::Clock {
                        u64::MAX
                    } else {
                        u32::MAX as u64
                    }
            {
                return Err(Status::InvalidParameter);
            }
            platform.set_value(kind, id, value, matching)?;
            Ok(4)
        }
        8 => {
            let value = platform.get_value(kind, id)?;
            if kind == Resource::Voltage && value > u32::MAX as u64 {
                return Err(Status::Extension);
            }
            put(response, 1, value as u32)?;
            if kind == Resource::Clock {
                put(response, 2, (value >> 32) as u32)?;
                Ok(12)
            } else {
                Ok(8)
            }
        }
        _ => Err(Status::NotSupported),
    }
}

fn supported<P: Platform>(
    platform: &mut P,
    kind: Resource,
    id: u32,
    start: u32,
    response: &mut [u8],
) -> Result<usize> {
    let attrs = platform.resource_attributes(kind, id)?;
    if attrs.value_count == 0 {
        return Err(Status::NotSupported);
    }
    let clock = kind == Resource::Clock;
    let linear = attrs.flags & if clock { 1 } else { 2 } != 0;
    let width = if clock {
        8
    } else if linear {
        12
    } else {
        4
    };
    let (first, returned, remaining) = if clock && linear {
        if attrs.value_count != 3 {
            return Err(Status::Extension);
        }
        (0, 3, 0) // C ignores start for linear clocks.
    } else {
        if start > attrs.value_count || (linear && start == attrs.value_count) {
            return Err(Status::InvalidParameter);
        }
        let capacity = response.len().saturating_sub(16) / width;
        let returned = if linear {
            1
        } else {
            (attrs.value_count - start).min(capacity as u32)
        };
        (start, returned, attrs.value_count - start - returned)
    };
    let len = 16usize
        .checked_add(returned as usize * width)
        .ok_or(Status::BadRange)?;
    if len > response.len() {
        return Err(Status::BadRange);
    }
    put(response, 1, 0)?;
    put(response, 2, remaining)?;
    put(response, 3, returned)?;
    for entry in 0..returned {
        let components = if !clock && linear { 3 } else { 1 };
        for component in 0..components {
            let index = (first + entry)
                .checked_mul(components)
                .and_then(|v| v.checked_add(component))
                .ok_or(Status::BadRange)?;
            let value = platform.supported_value(kind, id, index)?;
            let pos = 4 + entry as usize * (width / 4) + component as usize;
            put(response, pos, value as u32)?;
            if clock {
                put(response, pos + 1, (value >> 32) as u32)?;
            } else if value > u32::MAX as u64 {
                return Err(Status::Extension);
            }
        }
    }
    Ok(len)
}

fn hsm<P: Platform>(
    platform: &mut P,
    service: u8,
    request: &[u8],
    response: &mut [u8],
) -> Result<usize> {
    if !(2..=7).contains(&service) {
        return Err(Status::NotSupported);
    }
    let id_or_start = word(request, 0)?;
    match service {
        2 => {
            // C retains the state word (zero) even when the hardware reports an error.
            match platform.hart_state(id_or_start) {
                Ok(state) => put(response, 1, state as u32)?,
                Err(status) => put(response, 0, status.wire())?,
            }
            Ok(8)
        }
        3 => {
            let count = platform.hart_count()?;
            if count == 0 {
                return Err(Status::Extension);
            }
            if id_or_start > count {
                put(response, 0, Status::InvalidParameter.wire())?;
                put(response, 1, count)?;
                return Ok(12);
            }
            let returned =
                (count - id_or_start).min((response.len().saturating_sub(12) / 4) as u32);
            put(response, 1, count - id_or_start - returned)?;
            put(response, 2, returned)?;
            for index in 0..returned {
                let id = platform.hart_id(id_or_start + index)?;
                if id == u32::MAX {
                    return Err(Status::Extension);
                }
                put(response, 3 + index as usize, id)?;
            }
            Ok(12 + returned as usize * 4)
        }
        4 => {
            // No native suspend implementation: enumerate an empty list, not fake support.
            if id_or_start != 0 {
                put(response, 0, Status::InvalidParameter.wire())?;
            }
            Ok(12)
        }
        5 => {
            put(response, 0, Status::InvalidParameter.wire())?;
            Ok(24)
        }
        6 => {
            let address = word(request, 1)? as u64 | ((word(request, 2)? as u64) << 32);
            platform.hart_start(id_or_start, address)?;
            Ok(4)
        }
        7 => {
            platform.hart_stop(id_or_start)?;
            Ok(4)
        }
        _ => Err(Status::NotSupported),
    }
}

fn rtc<P: Platform>(
    platform: &mut P,
    service: u8,
    request: &[u8],
    response: &mut [u8],
) -> Result<usize> {
    if !(2..=9).contains(&service) {
        return Err(Status::NotSupported);
    }
    // C requires a dummy input word even on getters, pending and clear.
    let first = word(request, 0)?;
    match service {
        2 | 4 => {
            let time = Calendar {
                year: first,
                month: word(request, 1)?,
                day: word(request, 2)?,
                hour: word(request, 3)?,
                minute: word(request, 4)?,
                second: word(request, 5)?,
            };
            platform.rtc_set(service == 4, time)?;
            Ok(4)
        }
        3 | 5 => {
            for (i, value) in platform.rtc_get(service == 5)?.words().iter().enumerate() {
                put(response, i + 1, *value)?;
            }
            Ok(28)
        }
        // Fork returns raw bool in word 0, WITHOUT a leading success word.
        6 => {
            put(response, 0, platform.rtc_alarm_enabled()? as u32)?;
            Ok(4)
        }
        7 => {
            platform.rtc_set_alarm_enabled(first != 0)?;
            Ok(4)
        }
        8 => {
            put(response, 0, platform.rtc_pending()? as u32)?;
            Ok(4)
        }
        9 => {
            platform.rtc_clear_pending()?;
            Ok(4)
        }
        _ => Err(Status::NotSupported),
    }
}

fn msi<P: Platform>(
    platform: &mut P,
    service: u8,
    request: &[u8],
    response: &mut [u8],
) -> Result<usize> {
    if !(2..=7).contains(&service) {
        return Err(Status::NotSupported);
    }
    let (count, p2a) = platform.msi_info()?;
    if count == 0 || (p2a >= count && p2a != NO_P2A_MSI) {
        return Err(Status::Extension);
    }
    if service == 2 {
        put(response, 1, count)?;
        put(response, 2, p2a)?;
        return Ok(20);
    }
    let index = word(request, 0)?;
    if index >= count {
        return Err(Status::InvalidParameter);
    }
    match service {
        3 => {
            let attrs = platform.msi_attributes(index)?;
            put(response, 1, attrs.machine_mode_preferred as u32)?;
            response
                .get_mut(12..28)
                .ok_or(Status::BadRange)?
                .copy_from_slice(&attrs.name);
            Ok(28)
        }
        4 => {
            platform.msi_set_enabled(index, word(request, 1)? & 1 != 0)?;
            Ok(4)
        }
        5 => {
            let state = platform.msi_state(index)?;
            if state & !3 != 0 {
                return Err(Status::Extension);
            }
            put(response, 1, state)?;
            Ok(8)
        }
        6 => {
            let target = MsiTarget {
                address: word(request, 1)? as u64 | ((word(request, 2)? as u64) << 32),
                data: word(request, 3)?,
            };
            platform.msi_set_target(index, target)?;
            Ok(4)
        }
        7 => {
            let target = platform.msi_target(index)?;
            put(response, 1, target.address as u32)?;
            put(response, 2, (target.address >> 32) as u32)?;
            put(response, 3, target.data)?;
            Ok(16)
        }
        _ => Err(Status::NotSupported),
    }
}
