use spacemit_rpmi::{Identity, RequestOutcome, platform::*, process_request, wire::*};
use zerocopy::IntoBytes;

struct Absent;
impl Platform for Absent {}
fn identity() -> Identity<'static> {
    Identity {
        implementation_id: 0x52555354,
        implementation_version: 0x00010002,
        platform_info: b"native test",
        machine_mode: true,
    }
}
fn request(group: u16, service: u8, flags: u8, words: &[u32]) -> [u8; 256] {
    let mut bytes = [0; 256];
    bytes[..8].copy_from_slice(
        Header::new(group, service, flags, (words.len() * 4) as u16, 0x51a7).as_bytes(),
    );
    for (i, word) in words.iter().enumerate() {
        bytes[8 + 4 * i..12 + 4 * i].copy_from_slice(&word.to_le_bytes());
    }
    bytes
}
fn response<P: Platform>(platform: &mut P, group: u16, service: u8, words: &[u32]) -> Vec<u32> {
    let mut ack = [0xaa; 256];
    assert_eq!(
        process_request(
            identity(),
            platform,
            &request(group, service, 0, words),
            &mut ack
        ),
        Ok(RequestOutcome::Acknowledgement { doorbell: false })
    );
    let len = Header::read(&ack).unwrap().length.get() as usize;
    ack[8..8 + len]
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| u32::from_le_bytes(*b))
        .collect()
}
fn hex(text: &str) -> Vec<u8> {
    text.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| u8::from_str_radix(std::str::from_utf8(b).unwrap(), 16).unwrap())
        .collect()
}

#[test]
fn exact_seven_unmodified_c_base_fixtures() {
    // Test-only C identity 0/version 0.1; native deployments must supply their own identity.
    let c_identity = Identity {
        implementation_id: 0,
        implementation_version: 1,
        platform_info: b"",
        machine_mode: true,
    };
    for fixture in include_str!("fixtures/base.jsonl").lines() {
        let req = fixture
            .split("\"request\":\"")
            .nth(1)
            .unwrap()
            .split('"')
            .next()
            .unwrap();
        let expected = hex(fixture
            .split("\"response\":\"")
            .nth(1)
            .unwrap()
            .split('"')
            .next()
            .unwrap());
        let mut input = [0; 256];
        let req = hex(req);
        input[..req.len()].copy_from_slice(&req);
        let mut ack = [0xff; 256];
        assert_eq!(
            process_request(c_identity, &mut Absent, &input, &mut ack),
            Ok(RequestOutcome::Acknowledgement { doorbell: false })
        );
        assert_eq!(&ack[..expected.len()], expected, "{fixture}");
        assert!(ack[expected.len()..].iter().all(|v| *v == 0));
    }
}

#[test]
fn meaningful_native_identity_info_and_discovery() {
    assert_eq!(response(&mut Absent, 1, 2, &[]), [0, 0x10002]);
    assert_eq!(response(&mut Absent, 1, 3, &[]), [0, 0x52555354]);
    assert_eq!(response(&mut Absent, 1, 6, &[1]), [0, SPEC_VERSION]);
    for id in [0, 2, 3, 4, 5, 8, 14, 15, 0xffff, 0x10001] {
        assert_eq!(response(&mut Absent, 1, 6, &[id]), [0, 0]);
    }
    let mut ack = [0; 256];
    process_request(identity(), &mut Absent, &request(1, 5, 0, &[]), &mut ack).unwrap();
    assert_eq!(Header::read(&ack).unwrap().length.get(), 19);
    assert_eq!(&ack[12..16], &11u32.to_le_bytes());
    assert_eq!(&ack[16..27], b"native test");
}

#[test]
fn malformed_lengths_types_and_unknown_calls_are_bounded() {
    let mut ack = [0; 256];
    let mut input = request(1, 4, DOORBELL, &[]);
    input[4..6].copy_from_slice(&249u16.to_le_bytes());
    assert_eq!(
        process_request(identity(), &mut Absent, &input, &mut ack),
        Ok(RequestOutcome::Acknowledgement { doorbell: true })
    );
    assert_eq!(&ack[..8], &[1, 0, 4, 2, 4, 0, 0xa7, 0x51]);
    assert_eq!(&ack[8..12], &Status::InvalidParameter.wire().to_le_bytes());
    input[4..6].copy_from_slice(&248u16.to_le_bytes());
    process_request(identity(), &mut Absent, &input, &mut ack).unwrap();
    assert_eq!(&ack[8..12], &[0; 4]); // maximum payload accepted, extra bytes ignored like C
    input[3] = 0x10;
    process_request(identity(), &mut Absent, &input, &mut ack).unwrap();
    assert_eq!(&ack[8..12], &Status::InvalidParameter.wire().to_le_bytes());
    for flags in [2, 3, 4, 5, 6, 7] {
        input[3] = flags;
        assert_eq!(
            process_request(identity(), &mut Absent, &input, &mut ack),
            Ok(RequestOutcome::Ignored)
        );
    }
    assert_eq!(
        response(&mut Absent, 1, 6, &[]),
        [Status::InvalidParameter.wire()]
    );
    for (group, service) in [
        (1, 0),
        (1, 8),
        (1, 1),
        (3, 3),
        (4, 3),
        (5, 6),
        (6, 4),
        (0xffff, 8),
    ] {
        assert_eq!(
            response(&mut Absent, group, service, &[]),
            [Status::NotSupported.wire()]
        );
    }
    assert!(process_request(identity(), &mut Absent, &[], &mut []).is_err());
}

#[derive(Default)]
struct Truth {
    sets: Vec<(Resource, u32, u64, RateMatch)>,
    states: Vec<(Resource, u32, bool)>,
    target: Option<MsiTarget>,
    rtc_sets: Vec<(bool, Calendar)>,
}
impl Platform for Truth {
    fn group_available(&self, group: Group) -> bool {
        group != Group::Hsm
    } // engine still forbids reset/suspend/CPPC
    fn resource_count(&mut self, _: Resource) -> Result<u32> {
        Ok(2)
    }
    fn resource_attributes(&mut self, resource: Resource, id: u32) -> Result<ResourceAttributes> {
        Ok(ResourceAttributes {
            flags: if id == 0 || resource == Resource::DevicePower {
                0
            } else if resource == Resource::Clock {
                1
            } else {
                3
            },
            value_count: if id == 0 {
                9
            } else if resource == Resource::Clock {
                3
            } else {
                2
            },
            transition_latency: 5,
            name: *b"fixture resource",
        })
    }
    fn supported_value(&mut self, _: Resource, _: u32, index: u32) -> Result<u64> {
        Ok(100 + index as u64)
    }
    fn set_state(&mut self, resource: Resource, id: u32, value: bool) -> Result<()> {
        self.states.push((resource, id, value));
        Ok(())
    }
    fn get_state(&mut self, _: Resource, _: u32) -> Result<bool> {
        Ok(true)
    }
    fn set_value(
        &mut self,
        resource: Resource,
        id: u32,
        value: u64,
        matching: RateMatch,
    ) -> Result<()> {
        self.sets.push((resource, id, value, matching));
        Err(Status::HardwareFault)
    }
    fn get_value(&mut self, resource: Resource, _: u32) -> Result<u64> {
        Ok(if resource == Resource::Clock {
            0x1122334455667788
        } else {
            900
        })
    }
    fn rtc_get(&mut self, _: bool) -> Result<Calendar> {
        Ok(Calendar {
            year: 125,
            month: 9,
            day: 3,
            hour: 12,
            minute: 34,
            second: 56,
        })
    }
    fn rtc_set(&mut self, alarm: bool, time: Calendar) -> Result<()> {
        self.rtc_sets.push((alarm, time));
        Ok(())
    }
    fn rtc_alarm_enabled(&mut self) -> Result<bool> {
        Ok(true)
    }
    fn rtc_pending(&mut self) -> Result<bool> {
        Ok(true)
    }
    fn power_key_pending(&mut self) -> Result<u32> {
        Ok(0xa5)
    }
    fn msi_info(&mut self) -> Result<(u32, u32)> {
        Ok((2, 1))
    }
    fn msi_attributes(&mut self, _: u32) -> Result<MsiAttributes> {
        Ok(MsiAttributes {
            machine_mode_preferred: true,
            name: *b"fixture msi name",
        })
    }
    fn msi_state(&mut self, _: u32) -> Result<u32> {
        Ok(3)
    }
    fn msi_set_target(&mut self, _: u32, target: MsiTarget) -> Result<()> {
        if target.address != 0x1234_5678_0000_1000 {
            return Err(Status::InvalidAddress);
        }
        self.target = Some(target);
        Ok(())
    }
    fn msi_target(&mut self, _: u32) -> Result<MsiTarget> {
        self.target.ok_or(Status::InvalidState)
    }
}

#[test]
fn standard_resource_dispatch_validation_and_error_propagation() {
    let mut platform = Truth::default();
    assert_eq!(response(&mut platform, 8, 2, &[]), [0, 2]);
    assert_eq!(
        response(&mut platform, 8, 8, &[0]),
        [0, 0x55667788, 0x11223344]
    );
    assert_eq!(response(&mut platform, 7, 8, &[0]), [0, 900]);
    assert_eq!(response(&mut platform, 9, 5, &[0]), [0, 1]);
    assert_eq!(
        response(&mut platform, 9, 4, &[0]),
        [Status::InvalidParameter.wire()]
    ); // C table says 4 but handler reads 8
    assert_eq!(response(&mut platform, 9, 4, &[0, 1]), [0]);
    assert_eq!(platform.states, [(Resource::DevicePower, 0, true)]);
    for (group, service, input) in [
        (8, 7, vec![0, 3, 10, 0]),
        (8, 7, vec![0, 0, 0, 0]),
        (8, 7, vec![0, 0, u32::MAX, u32::MAX]),
        (8, 7, vec![0, 0, 10]),
        (7, 7, vec![0, 0]),
        (7, 7, vec![0, u32::MAX]),
        (8, 8, vec![2]),
    ] {
        assert_eq!(
            response(&mut platform, group, service, &input),
            [Status::InvalidParameter.wire()]
        );
    }
    assert!(platform.sets.is_empty());
    assert_eq!(
        response(&mut platform, 8, 7, &[1, 2, 0x44556677, 0x112233]),
        [Status::HardwareFault.wire()]
    );
    assert_eq!(
        platform.sets,
        [(Resource::Clock, 1, 0x0011223344556677, RateMatch::RoundUp)]
    );
    for group in [3, 4, 5, 6, 10, 11, 12, 13] {
        assert_eq!(response(&mut platform, 1, 6, &[group]), [0, 0]);
    }
}

#[test]
fn rate_level_pagination_and_linear_vendor_layouts() {
    let mut platform = Truth::default();
    let rates = response(&mut platform, 8, 4, &[0, 0]);
    assert_eq!(&rates[..4], [0, 0, 0, 9]);
    assert_eq!(&rates[4..8], [100, 0, 101, 0]);
    assert_eq!(response(&mut platform, 8, 4, &[0, 9]), [0, 0, 0, 0]); // no C unsigned loop underflow
    assert_eq!(
        response(&mut platform, 8, 4, &[0, 10]),
        [Status::InvalidParameter.wire()]
    );
    assert_eq!(
        response(&mut platform, 8, 4, &[1, u32::MAX]),
        [0, 0, 0, 3, 100, 0, 101, 0, 102, 0]
    );
    assert_eq!(
        response(&mut platform, 7, 4, &[1, 1]),
        [0, 0, 0, 1, 103, 104, 105]
    );
    assert_eq!(
        response(&mut platform, 7, 4, &[1, 2]),
        [Status::InvalidParameter.wire()]
    );
    assert_eq!(response(&mut platform, 7, 4, &[0, 8]), [0, 0, 0, 1, 108]); // discrete flag is zero in fork
    // Minimum-slot pagination: only five 64-bit rates fit.
    let mut input = [0; 64];
    let full = request(8, 4, 0, &[0, 0]);
    input.copy_from_slice(&full[..64]);
    let mut ack = [0; 64];
    process_request(identity(), &mut platform, &input, &mut ack).unwrap();
    assert_eq!(Header::read(&ack).unwrap().length.get(), 56);
    assert_eq!(&ack[16..24], &[4, 0, 0, 0, 5, 0, 0, 0]);
}

#[test]
fn fork_rtc_boolean_and_msi_target_validation() {
    let mut platform = Truth::default();
    assert_eq!(
        response(&mut platform, 14, 3, &[]),
        [Status::InvalidParameter.wire()]
    );
    assert_eq!(
        response(&mut platform, 14, 3, &[0]),
        [0, 125, 9, 3, 12, 34, 56]
    );
    assert_eq!(
        response(&mut platform, 14, 4, &[125, 9, 3, 12, 34, 56]),
        [0]
    );
    assert!(platform.rtc_sets[0].0);
    for service in [6, 8] {
        assert_eq!(response(&mut platform, 14, service, &[0]), [1]);
    }
    assert_eq!(response(&mut platform, 15, 2, &[0]), [0xa5]);
    assert_eq!(response(&mut platform, 2, 2, &[]), [0, 2, 1, 0, 0]);
    assert_eq!(response(&mut platform, 2, 5, &[0]), [0, 3]);
    assert_eq!(
        response(&mut platform, 2, 6, &[0, 0, 0, 42]),
        [Status::InvalidAddress.wire()]
    );
    assert_eq!(platform.target, None);
    assert_eq!(
        response(&mut platform, 2, 6, &[0, 0x1000, 0x12345678, 42]),
        [0]
    );
    assert_eq!(
        response(&mut platform, 2, 7, &[0]),
        [0, 0x1000, 0x12345678, 42]
    );
    assert_eq!(
        response(&mut platform, 2, 5, &[2]),
        [Status::InvalidParameter.wire()]
    );
}

#[test]
fn posted_request_executes_once_without_ack_and_default_callbacks_fail_closed() {
    let mut platform = Truth::default();
    let mut ack = [0; 256];
    assert_eq!(
        process_request(
            identity(),
            &mut platform,
            &request(9, 4, 1, &[0, 1]),
            &mut ack
        ),
        Ok(RequestOutcome::Posted)
    );
    assert_eq!(platform.states.len(), 1);
    // Merely advertising a group does not turn missing physical callbacks into success.
    struct Advertised;
    impl Platform for Advertised {
        fn group_available(&self, _: Group) -> bool {
            true
        }
    }
    assert_eq!(
        response(&mut Advertised, 8, 2, &[]),
        [Status::NotSupported.wire()]
    );
}

#[test]
fn hsm_cold_discovery_noncontiguous_harts_and_truthful_start_errors() {
    #[derive(Default)]
    struct Harts {
        starts: Vec<(u32, u64)>,
        stops: Vec<u32>,
    }
    impl Platform for Harts {
        fn group_available(&self, g: Group) -> bool {
            g == Group::Hsm
        }
        fn hart_count(&mut self) -> Result<u32> {
            Ok(15)
        }
        fn hart_id(&mut self, index: u32) -> Result<u32> {
            Ok(index * 2)
        }
        fn hart_state(&mut self, id: u32) -> Result<HartState> {
            if !id.is_multiple_of(2) {
                Err(Status::InvalidParameter)
            } else {
                Ok(HartState::Stopped)
            }
        }
        fn hart_start(&mut self, id: u32, address: u64) -> Result<()> {
            self.starts.push((id, address));
            Err(Status::Denied)
        }
        fn hart_stop(&mut self, id: u32) -> Result<()> {
            self.stops.push(id);
            Err(Status::Busy)
        }
    }
    let mut harts = Harts::default();
    assert_eq!(response(&mut harts, 1, 6, &[5]), [0, SPEC_VERSION]);
    assert_eq!(response(&mut harts, 5, 2, &[2]), [0, 1]);
    assert_eq!(
        response(&mut harts, 5, 2, &[3]),
        [Status::InvalidParameter.wire(), 0]
    );
    assert_eq!(response(&mut harts, 5, 3, &[14]), [0, 0, 1, 28]);
    assert_eq!(response(&mut harts, 5, 3, &[15]), [0, 0, 0]);
    assert_eq!(
        response(&mut harts, 5, 3, &[16]),
        [Status::InvalidParameter.wire(), 15, 0]
    );
    assert_eq!(response(&mut harts, 5, 4, &[0]), [0, 0, 0]);
    assert_eq!(
        response(&mut harts, 5, 5, &[0]),
        [Status::InvalidParameter.wire(), 0, 0, 0, 0, 0]
    );
    assert_eq!(
        response(&mut harts, 5, 8, &[2, 0, 0, 0]),
        [Status::NotSupported.wire()]
    );
    assert_eq!(
        response(&mut harts, 5, 6, &[2, 0x1000]),
        [Status::InvalidParameter.wire()]
    );
    assert!(harts.starts.is_empty());
    assert_eq!(
        response(&mut harts, 5, 6, &[2, 0x1000, 0x11223344]),
        [Status::Denied.wire()]
    );
    assert_eq!(harts.starts, [(2, 0x1122334400001000)]);
    assert_eq!(response(&mut harts, 5, 7, &[2]), [Status::Busy.wire()]);
    let mut input = [0; 64];
    input.copy_from_slice(&request(5, 3, 0, &[0])[..64]);
    let mut ack = [0; 64];
    process_request(identity(), &mut harts, &input, &mut ack).unwrap();
    assert_eq!(&ack[12..20], &[4, 0, 0, 0, 11, 0, 0, 0]);
    assert_eq!(Header::read(&ack).unwrap().length.get(), 56);
}

#[test]
fn hsm_unavailable_in_s_mode_even_when_platform_supports_it() {
    #[derive(Default)]
    struct Harts {
        starts: Vec<(u32, u64)>,
        stops: Vec<u32>,
    }
    impl Platform for Harts {
        fn group_available(&self, group: Group) -> bool {
            group == Group::Hsm
        }
        fn hart_start(&mut self, id: u32, address: u64) -> Result<()> {
            self.starts.push((id, address));
            Err(Status::Denied)
        }
        fn hart_stop(&mut self, id: u32) -> Result<()> {
            self.stops.push(id);
            Err(Status::Busy)
        }
    }
    let mut harts = Harts::default();
    let mut context = identity();
    context.machine_mode = false;
    let mut ack = [0; 256];
    process_request(context, &mut harts, &request(1, 6, 0, &[5]), &mut ack).unwrap();
    assert_eq!(Header::read(&ack).unwrap().length.get(), 8);
    assert_eq!(&ack[8..16], &[0; 8]); // HSM probe must not advertise M-mode-only services.
    for (service, words) in [(6, vec![2, 0x1000, 0x11223344]), (7, vec![2])] {
        let input = request(5, service, 0, &words);
        process_request(context, &mut harts, &input, &mut ack).unwrap();
        assert_eq!(Header::read(&ack).unwrap().length.get(), 4);
        assert_eq!(&ack[8..12], &Status::NotSupported.wire().to_le_bytes());
        assert_eq!(
            process_request(
                context,
                &mut harts,
                &request(5, service, 1, &words),
                &mut ack
            ),
            Ok(RequestOutcome::Posted)
        );
    }
    assert!(harts.starts.is_empty());
    assert!(harts.stops.is_empty());
}

#[test]
fn every_status_is_encoded_as_signed_little_endian_without_spurious_data() {
    struct Error(Status);
    impl Platform for Error {
        fn group_available(&self, _: Group) -> bool {
            true
        }
        fn resource_count(&mut self, _: Resource) -> Result<u32> {
            Err(self.0)
        }
    }
    for status in [
        Status::Failed,
        Status::NotSupported,
        Status::InvalidParameter,
        Status::Denied,
        Status::InvalidAddress,
        Status::Already,
        Status::Extension,
        Status::HardwareFault,
        Status::Busy,
        Status::InvalidState,
        Status::BadRange,
        Status::Timeout,
        Status::Io,
        Status::NoData,
    ] {
        assert_eq!(response(&mut Error(status), 8, 2, &[]), [status.wire()]);
    }
}

#[test]
fn msi_absent_p2a_sentinel_preserved_but_bad_platform_metadata_rejected() {
    struct Msi(u32, u32);
    impl Platform for Msi {
        fn group_available(&self, g: Group) -> bool {
            g == Group::SystemMsi
        }
        fn msi_info(&mut self) -> Result<(u32, u32)> {
            Ok((self.0, self.1))
        }
    }
    assert_eq!(
        response(&mut Msi(2, NO_P2A_MSI), 2, 2, &[]),
        [0, 2, u32::MAX, 0, 0]
    );
    assert_eq!(
        response(&mut Msi(2, 2), 2, 2, &[]),
        [Status::Extension.wire()]
    );
    assert_eq!(
        response(&mut Msi(0, NO_P2A_MSI), 2, 2, &[]),
        [Status::Extension.wire()]
    );
}
