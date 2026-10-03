//! Read-only boot contracts and an explicitly gated core-1 acknowledgement.
//! Addresses are plans for generated-PAC adapters, not handwritten registers.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Target {
    N308,
    Rt24Core0,
    Rt24Core1,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Region {
    pub start: u64,
    pub size: u64,
}
impl Region {
    pub fn end(self) -> Option<u64> {
        self.start.checked_add(self.size)
    }
    pub fn overlaps(self, other: Self) -> bool {
        match (self.end(), other.end()) {
            (Some(a), Some(b)) => self.start < b && other.start < a,
            _ => true,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BootPlan {
    pub target: Target,
    pub hart: u32,
    pub elf_bits: u8,
    pub image: Region,
    pub resource_table: Region,
    /// The *opposite* core's low boot-entry register, repurposed by SPL.
    pub ready_flag: Option<u64>,
}

/// K1 entry comes from the selected host DT, not ELF e_entry alone.
/// Caller must reconcile DDR alias/remap and carveouts with that DT.
pub const fn n308_plan(dt_entry: u32) -> BootPlan {
    BootPlan {
        target: Target::N308,
        hart: 0,
        elf_bits: 32,
        image: Region {
            start: dt_entry as u64,
            size: 0x20_0000,
        },
        resource_table: Region {
            start: 0x302f_c000,
            size: 0x4000,
        },
        ready_flag: None,
    }
}

pub const RT24_CORE0: BootPlan = BootPlan {
    target: Target::Rt24Core0,
    hart: 0,
    elf_bits: 64,
    image: Region {
        start: 0x1_0020_0000,
        size: 0x20_0000,
    },
    resource_table: Region {
        start: 0x1_006f_c000,
        size: 0x4000,
    },
    ready_flag: Some(0xc088_008c), // RCPU_CORE1_BOOT_ENTRY_LO
};
pub const RT24_CORE1: BootPlan = BootPlan {
    target: Target::Rt24Core1,
    hart: 1,
    elf_bits: 64,
    image: Region {
        start: 0x1_0080_0000,
        size: 0x20_0000,
    },
    resource_table: Region {
        start: 0x1_00cf_c000,
        size: 0x4000,
    },
    ready_flag: Some(0xc088_007c), // RCPU_CORE0_BOOT_ENTRY_LO
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BootError {
    InvalidRegion,
    Overlap,
    EntryMismatch,
    ElfClassMismatch,
    HartMismatch,
    Core0ManagementUnsupported,
    NoK1RegisterHandshake,
    RpmiMustBeDisabled,
    PrerequisitesMissing,
    LoaderFlagNotCleared,
    HostManagementConsumersStillEnabled,
}

impl BootPlan {
    /// Validates the static layout and the actual loader-selected entry/class.
    /// Does not validate DT shared-memory lengths, DDR aliases, or firmware ELF
    /// segments: the integration must check those independently.
    pub fn validate(self, loader_entry: u64, elf_bits: u8, hart: u32) -> Result<(), BootError> {
        if self.image.size == 0
            || self.resource_table.size == 0
            || self.image.end().is_none()
            || self.resource_table.end().is_none()
            || self.image.start & 3 != 0
            || self.resource_table.start & 3 != 0
            || (self.elf_bits == 32
                && (self.image.end().unwrap() > 1u64 << 32
                    || self.resource_table.end().unwrap() > 1u64 << 32))
        {
            return Err(BootError::InvalidRegion);
        }
        if self.image.overlaps(self.resource_table) {
            return Err(BootError::Overlap);
        }
        if loader_entry != self.image.start {
            return Err(BootError::EntryMismatch);
        }
        if elf_bits != self.elf_bits {
            return Err(BootError::ElfClassMismatch);
        }
        if hart != self.hart {
            return Err(BootError::HartMismatch);
        }
        Ok(())
    }
}

/// Integration attestations, not automatic hardware discovery. In particular,
/// UART initialization cannot establish these prerequisites.
#[derive(Clone, Copy, Debug, Default)]
pub struct ReadyPrerequisites {
    pub board_configuration_validated: bool,
    pub shared_memory_and_cache_policy_validated: bool,
    pub interrupt_and_mailbox_configuration_ready: bool,
    pub host_pm_paths_disabled: bool,
    pub rpmi_disabled_in_board_configuration: bool,
}

/// Implement with generated PAC accesses; callbacks must preserve device ordering.
/// `publish_barrier` must make preceding setup visible before the MMIO ready write.
pub trait BootIo {
    fn read_ready_flag(&mut self, address: u64) -> u32;
    fn publish_barrier(&mut self);
    fn write_ready_flag(&mut self, address: u64, value: u32);
}

/// Signal loader completion for the explicitly RPMI-disabled core-1 profile.
/// Core 0 is always refused: this runtime is not a management/PM replacement.
/// The loader must have cleared the opposite flag. This function does not
/// advertise an RPMI service or prove Linux transport/silicon bring-up.
pub fn signal_ready(
    target: Target,
    actual_hart: u32,
    prerequisites: ReadyPrerequisites,
    io: &mut impl BootIo,
) -> Result<(), BootError> {
    match target {
        Target::Rt24Core0 => return Err(BootError::Core0ManagementUnsupported),
        Target::N308 => return Err(BootError::NoK1RegisterHandshake),
        Target::Rt24Core1 => {}
    }
    acknowledge(RT24_CORE1, actual_hart, prerequisites, io)
}

/// Explicit experimental core-0 lab configuration. This is NOT management-ready
/// and cannot support normal AP boot: OpenSBI HSM discovery/start is essential.
#[derive(Clone, Copy, Debug, Default)]
pub struct LabReadyPrerequisites {
    pub runtime: ReadyPrerequisites,
    pub opensbi_hsm_and_all_host_management_consumers_disabled: bool,
}

/// Bypass the core-0 default refusal ONLY in a controlled, non-management lab.
/// This uses the same SPL flag, so the host cannot distinguish it from real
/// management readiness. Keep it out of a normal boot image.
///
/// # Safety
/// The caller must ensure the actual host does not rely on ANY core-0 management
/// service (including OpenSBI hart-start), and has disabled all suspend/resume
/// and hibernation paths. Boolean attestations are not a host configuration tool.
pub unsafe fn signal_experimental_lab_ready(
    actual_hart: u32,
    prerequisites: LabReadyPrerequisites,
    io: &mut impl BootIo,
) -> Result<(), BootError> {
    if !prerequisites.opensbi_hsm_and_all_host_management_consumers_disabled {
        return Err(BootError::HostManagementConsumersStillEnabled);
    }
    acknowledge(RT24_CORE0, actual_hart, prerequisites.runtime, io)
}

fn acknowledge(
    plan: BootPlan,
    actual_hart: u32,
    prerequisites: ReadyPrerequisites,
    io: &mut impl BootIo,
) -> Result<(), BootError> {
    if actual_hart != plan.hart {
        return Err(BootError::HartMismatch);
    }
    if !prerequisites.rpmi_disabled_in_board_configuration {
        return Err(BootError::RpmiMustBeDisabled);
    }
    if !prerequisites.board_configuration_validated
        || !prerequisites.shared_memory_and_cache_policy_validated
        || !prerequisites.interrupt_and_mailbox_configuration_ready
        || !prerequisites.host_pm_paths_disabled
    {
        return Err(BootError::PrerequisitesMissing);
    }
    let address = plan.ready_flag.unwrap();
    if io.read_ready_flag(address) != 0 {
        return Err(BootError::LoaderFlagNotCleared);
    }
    io.publish_barrier();
    io.write_ready_flag(address, 1);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;
    #[derive(Default)]
    struct Io {
        flag: u32,
        events: Vec<(u64, u32)>,
    }
    impl BootIo for Io {
        fn read_ready_flag(&mut self, address: u64) -> u32 {
            self.events.push((address, self.flag));
            self.flag
        }
        fn publish_barrier(&mut self) {
            self.events.push((0, 0));
        }
        fn write_ready_flag(&mut self, address: u64, value: u32) {
            self.events.push((address, value));
        }
    }
    fn ready() -> ReadyPrerequisites {
        ReadyPrerequisites {
            board_configuration_validated: true,
            shared_memory_and_cache_policy_validated: true,
            interrupt_and_mailbox_configuration_ready: true,
            host_pm_paths_disabled: true,
            rpmi_disabled_in_board_configuration: true,
        }
    }
    #[test]
    fn vendor_layouts_and_swapped_flags() {
        for p in [RT24_CORE0, RT24_CORE1, n308_plan(0x3080_0000)] {
            assert_eq!(p.validate(p.image.start, p.elf_bits, p.hart), Ok(()));
        }
        assert_eq!(RT24_CORE0.ready_flag, Some(0xc088_008c));
        assert_eq!(RT24_CORE1.ready_flag, Some(0xc088_007c));
        assert_eq!(RT24_CORE1.image.start, 0x100800000);
        assert_eq!(RT24_CORE0.image.start, 0x100200000);
    }
    #[test]
    fn detects_wrong_loader_configuration_and_layout() {
        assert_eq!(
            RT24_CORE1.validate(0x100800000, 64, 0),
            Err(BootError::HartMismatch)
        );
        assert_eq!(
            RT24_CORE1.validate(0x100800000, 32, 1),
            Err(BootError::ElfClassMismatch)
        );
        assert_eq!(
            RT24_CORE1.validate(0x800000, 64, 1),
            Err(BootError::EntryMismatch)
        );
        let mut p = RT24_CORE1;
        p.image.size = u64::MAX;
        assert_eq!(
            p.validate(p.image.start, 64, 1),
            Err(BootError::InvalidRegion)
        );
        let p = n308_plan(0x3020_0000);
        assert_eq!(p.validate(p.image.start, 32, 0), Err(BootError::Overlap));
        let p = n308_plan(0xfff0_0000);
        assert_eq!(
            p.validate(p.image.start, 32, 0),
            Err(BootError::InvalidRegion)
        );
        let p = n308_plan(0x3080_0004);
        assert_eq!(p.validate(p.image.start, 32, 0), Ok(()));
        let p = n308_plan(0x3080_0002);
        assert_eq!(
            p.validate(p.image.start, 32, 0),
            Err(BootError::InvalidRegion)
        );
    }
    #[test]
    fn core1_ack_orders_read_barrier_and_exact_write() {
        let mut io = Io::default();
        assert_eq!(signal_ready(Target::Rt24Core1, 1, ready(), &mut io), Ok(()));
        assert_eq!(io.events, [(0xc088007c, 0), (0, 0), (0xc088007c, 1)]);
    }
    #[test]
    fn rejects_fake_management_and_uncleared_flags() {
        let mut io = Io::default();
        assert_eq!(
            signal_ready(Target::Rt24Core0, 0, ready(), &mut io),
            Err(BootError::Core0ManagementUnsupported)
        );
        assert_eq!(
            signal_ready(Target::N308, 0, ready(), &mut io),
            Err(BootError::NoK1RegisterHandshake)
        );
        assert!(io.events.is_empty());
        io.flag = 1;
        assert_eq!(
            signal_ready(Target::Rt24Core1, 1, ready(), &mut io),
            Err(BootError::LoaderFlagNotCleared)
        );
        assert_eq!(io.events, [(0xc088007c, 1)]);
    }
    #[test]
    fn lab_override_is_explicit_and_not_management_ready() {
        let mut io = Io::default();
        let mut lab = LabReadyPrerequisites {
            runtime: ready(),
            opensbi_hsm_and_all_host_management_consumers_disabled: false,
        };
        // Mock-only safety: no hardware or management host is present.
        assert_eq!(
            unsafe { signal_experimental_lab_ready(0, lab, &mut io) },
            Err(BootError::HostManagementConsumersStillEnabled)
        );
        assert!(io.events.is_empty());
        lab.opensbi_hsm_and_all_host_management_consumers_disabled = true;
        assert_eq!(
            unsafe { signal_experimental_lab_ready(1, lab, &mut io) },
            Err(BootError::HartMismatch)
        );
        assert!(io.events.is_empty());
        assert_eq!(
            unsafe { signal_experimental_lab_ready(0, lab, &mut io) },
            Ok(())
        );
        assert_eq!(io.events, [(0xc088008c, 0), (0, 0), (0xc088008c, 1)]);
        assert_eq!(
            signal_ready(Target::Rt24Core0, 0, ready(), &mut io),
            Err(BootError::Core0ManagementUnsupported)
        );
    }
    #[test]
    fn every_prerequisite_is_required_before_io() {
        for missing in 0..5 {
            let mut p = ready();
            match missing {
                0 => p.board_configuration_validated = false,
                1 => p.shared_memory_and_cache_policy_validated = false,
                2 => p.interrupt_and_mailbox_configuration_ready = false,
                3 => p.host_pm_paths_disabled = false,
                _ => p.rpmi_disabled_in_board_configuration = false,
            }
            let mut io = Io::default();
            assert!(signal_ready(Target::Rt24Core1, 1, p, &mut io).is_err());
            assert!(io.events.is_empty());
        }
        let mut io = Io::default();
        assert_eq!(
            signal_ready(Target::Rt24Core1, 0, ready(), &mut io),
            Err(BootError::HartMismatch)
        );
        assert!(io.events.is_empty());
    }
}
