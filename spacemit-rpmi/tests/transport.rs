use spacemit_rpmi::{Identity, Server, platform::*, transport::*, wire::*};
use zerocopy::IntoBytes;

#[derive(Default)]
struct Memory {
    bytes: Vec<u8>,
    events: Vec<String>,
}
impl Memory {
    fn new(size: usize) -> Self {
        Self {
            bytes: vec![0; size],
            events: vec![],
        }
    }
    fn index(&self, offset: usize) -> u32 {
        u32::from_le_bytes(self.bytes[offset..offset + 4].try_into().unwrap())
    }
}
impl SharedMemory for Memory {
    fn len(&self) -> usize {
        self.bytes.len()
    }
    fn invalidate(&mut self, o: usize, n: usize) {
        self.events.push(format!("invalidate {o} {n}"));
    }
    fn clean(&mut self, o: usize, n: usize) {
        self.events.push(format!("clean {o} {n}"));
    }
    fn acquire(&mut self) {
        self.events.push("acquire".into());
    }
    fn release(&mut self) {
        self.events.push("release".into());
    }
    fn read(&mut self, o: usize, b: &mut [u8]) -> Result<()> {
        b.copy_from_slice(self.bytes.get(o..o + b.len()).ok_or(Status::BadRange)?);
        self.events.push(format!("read {o} {}", b.len()));
        Ok(())
    }
    fn write(&mut self, o: usize, b: &[u8]) -> Result<()> {
        self.bytes
            .get_mut(o..o + b.len())
            .ok_or(Status::BadRange)?
            .copy_from_slice(b);
        self.events.push(format!("write {o} {}", b.len()));
        Ok(())
    }
    fn read_index(&mut self, o: usize) -> Result<u32> {
        self.events.push(format!("read-index {o}"));
        Ok(self.index(o))
    }
    fn write_index(&mut self, o: usize, v: u32) -> Result<()> {
        self.bytes[o..o + 4].copy_from_slice(&v.to_le_bytes());
        self.events.push(format!("write-index {o} {v}"));
        Ok(())
    }
}
fn layout() -> Layout {
    Layout::new(256, 4096, 4096, 16384).unwrap()
}
fn transport() -> Transport<Memory> {
    Transport::new(Memory::new(16384), layout()).unwrap()
}
fn slot(token: u16) -> [u8; 256] {
    let mut b = [0; 256];
    b[..8].copy_from_slice(Header::new(1, 4, 0, 0, token).as_bytes());
    b
}
fn identity() -> Identity<'static> {
    Identity {
        implementation_id: 0x52555354,
        implementation_version: 0x10000,
        platform_info: b"",
        machine_mode: true,
    }
}

#[test]
fn c_queue_offsets_capacity_and_wrap_for_all_four_queues() {
    for (queue, base) in [
        (Queue::A2pRequest, 0),
        (Queue::P2aAcknowledgement, 4096),
        (Queue::P2aRequest, 8192),
        (Queue::A2pAcknowledgement, 12288),
    ] {
        let mut t = transport();
        assert!(t.is_empty(queue).unwrap());
        for token in 0..13 {
            t.enqueue(queue, &slot(token)).unwrap();
        }
        assert!(t.is_full(queue).unwrap());
        assert_eq!(t.enqueue(queue, &slot(13)), Err(Status::Io));
        let mut output = [0; 256];
        for token in 0..13 {
            t.dequeue(queue, &mut output).unwrap();
            assert_eq!(Header::read(&output).unwrap().token.get(), token);
        }
        assert_eq!(t.dequeue(queue, &mut output), Err(Status::Io));
        t.enqueue(queue, &slot(99)).unwrap(); // tail wraps 13 -> 0, data-slot 13 at +3840
        let memory = t.into_memory();
        assert_eq!(memory.index(base), 13);
        assert_eq!(memory.index(base + 256), 0);
        assert_eq!(&memory.bytes[base + 3840..base + 4096], &slot(99));
        let mut t = Transport::new(memory, layout()).unwrap();
        t.dequeue(queue, &mut output).unwrap();
        assert_eq!(Header::read(&output).unwrap().token.get(), 99);
        let memory = t.into_memory();
        assert_eq!(memory.index(base), 0);
    }
}

#[test]
fn c_two_queue_variant_and_overflow_invalid_configs() {
    let l = Layout::new(64, 256, 0, 512).unwrap();
    assert_eq!(l.size(), 512);
    assert!(!l.has_p2a_channel());
    assert_eq!(l.queue(Queue::P2aRequest), Err(Status::NotSupported));
    let mut t = Transport::new(Memory::new(512), l).unwrap();
    t.enqueue(Queue::A2pRequest, &[0; 64]).unwrap();
    assert!(t.is_full(Queue::A2pRequest).unwrap()); // two data slots, one usable
    for args in [
        (32, 256, 0, 512),
        (96, 384, 0, 768),
        (64, 192, 0, 512),
        (64, 257, 0, 1024),
        (64, 256, 192, 1024),
        (256, 4096, 4096, 16383),
        (131072, 524288, 0, 1048576),
        (64, usize::MAX - 63, 0, usize::MAX),
    ] {
        assert!(
            Layout::new(args.0, args.1, args.2, args.3).is_err(),
            "{args:?}"
        );
    }
    assert!(Transport::new(Memory::new(16), layout()).is_err());
    assert_eq!(
        t.enqueue(Queue::A2pRequest, &[0; 63]),
        Err(Status::InvalidParameter)
    );
}

#[test]
fn corrupt_indices_fail_before_any_payload_access() {
    for offset in [0, 256] {
        let mut memory = Memory::new(16384);
        memory.bytes[offset..offset + 4].copy_from_slice(&14u32.to_le_bytes());
        let mut t = Transport::new(memory, layout()).unwrap();
        assert_eq!(
            t.enqueue(Queue::A2pRequest, &slot(1)),
            Err(Status::InvalidState)
        );
        assert_eq!(
            t.dequeue(Queue::A2pRequest, &mut [0; 256]),
            Err(Status::InvalidState)
        );
        assert!(
            !t.into_memory()
                .events
                .iter()
                .any(|s| s.starts_with("write") || s.starts_with("read "))
        );
    }
}

#[test]
fn cache_and_fence_publication_and_consumption_order_matches_host_contract() {
    let mut t = transport();
    t.enqueue(Queue::A2pRequest, &slot(1)).unwrap();
    let mut memory = t.into_memory();
    assert_eq!(
        memory.events,
        [
            "invalidate 0 4",
            "read-index 0",
            "invalidate 256 4",
            "read-index 256",
            "acquire",
            "write 512 256",
            "clean 512 256",
            "release",
            "write-index 256 1",
            "clean 256 4",
            "release"
        ]
    );
    memory.events.clear();
    let mut t = Transport::new(memory, layout()).unwrap();
    t.dequeue(Queue::A2pRequest, &mut [0; 256]).unwrap();
    assert_eq!(
        t.into_memory().events,
        [
            "invalidate 0 4",
            "read-index 0",
            "invalidate 256 4",
            "read-index 256",
            "acquire",
            "invalidate 512 256",
            "read 512 256",
            "acquire",
            "release",
            "write-index 0 1",
            "clean 0 4",
            "release"
        ]
    );
}

#[test]
fn explicit_initialization_not_attach_resets_queues() {
    let mut memory = Memory::new(16448);
    memory.bytes.fill(0x55);
    let mut t = Transport::new(memory, layout()).unwrap();
    assert_eq!(t.is_empty(Queue::A2pRequest), Err(Status::InvalidState));
    t.initialize().unwrap();
    let memory = t.into_memory();
    assert!(memory.bytes[..16384].iter().all(|b| *b == 0));
    assert!(memory.bytes[16384..].iter().all(|b| *b == 0x55));
    assert_eq!(memory.events.last().unwrap(), "release");
}

#[derive(Default)]
struct Hardware {
    calls: usize,
    doorbells: usize,
    fail_doorbell: bool,
}
impl Platform for Hardware {
    fn group_available(&self, group: Group) -> bool {
        matches!(group, Group::DevicePower | Group::SystemMsi)
    }
    fn resource_count(&mut self, _: Resource) -> Result<u32> {
        Ok(1)
    }
    fn set_state(&mut self, _: Resource, _: u32, _: bool) -> Result<()> {
        self.calls += 1;
        Ok(())
    }
    fn notify_p2a(&mut self) -> Result<()> {
        self.doorbells += 1;
        if self.fail_doorbell {
            Err(Status::HardwareFault)
        } else {
            Ok(())
        }
    }
}
fn side_effect(flags: u8) -> [u8; 256] {
    let mut b = slot(42);
    b[..8].copy_from_slice(Header::new(9, 4, flags, 8, 42).as_bytes());
    b[12] = 1;
    b
}

#[test]
fn saturated_ack_retained_without_side_effect_replay_or_spinning() {
    let mut t = transport();
    for token in 0..13 {
        t.enqueue(Queue::P2aAcknowledgement, &slot(token)).unwrap();
    }
    t.enqueue(Queue::A2pRequest, &side_effect(DOORBELL))
        .unwrap();
    let mut server = Server::<_, 256>::new(identity(), Hardware::default()).unwrap();
    let result = server.poll(&mut t, 13).unwrap();
    assert_eq!(result.processed, 1);
    assert!(result.blocked);
    assert!(server.has_pending_ack());
    assert_eq!(server.platform_mut().calls, 1);
    assert_eq!(server.platform_mut().doorbells, 0);
    let result = server.poll(&mut t, 13).unwrap();
    assert_eq!(result.processed, 0);
    assert!(result.blocked);
    assert_eq!(server.platform_mut().calls, 1);
    // A host timeout does not authorize replay or resetting the queues. This late ACK
    // keeps token 42; host matching/timeout policy decides whether anyone accepts it.
    t.dequeue(Queue::P2aAcknowledgement, &mut [0; 256]).unwrap();
    let result = server.poll(&mut t, 0).unwrap();
    assert_eq!(result.acknowledged, 1);
    assert!(!server.has_pending_ack());
    assert_eq!(server.platform_mut().calls, 1);
    assert_eq!(server.platform_mut().doorbells, 1);
    let mut output = [0; 256];
    for _ in 0..13 {
        t.dequeue(Queue::P2aAcknowledgement, &mut output).unwrap();
    }
    assert_eq!(Header::read(&output).unwrap().token.get(), 42);
    assert_eq!(output[3], 2);
}

#[test]
fn bounded_fifo_processing_preserves_arbitrary_tokens_and_posted_semantics() {
    let mut t = transport();
    for token in [0xfffe, 1, 0, 0x8080] {
        t.enqueue(Queue::A2pRequest, &slot(token)).unwrap();
    }
    let mut server = Server::<_, 256>::new(identity(), Hardware::default()).unwrap();
    assert_eq!(server.poll(&mut t, 2).unwrap().processed, 2);
    assert!(!t.is_empty(Queue::A2pRequest).unwrap());
    assert_eq!(server.poll(&mut t, 2).unwrap().processed, 2);
    let mut output = [0; 256];
    for token in [0xfffe, 1, 0, 0x8080] {
        t.dequeue(Queue::P2aAcknowledgement, &mut output).unwrap();
        assert_eq!(Header::read(&output).unwrap().token.get(), token);
    }
    t.enqueue(Queue::A2pRequest, &side_effect(1)).unwrap();
    let result = server.poll(&mut t, 1).unwrap();
    assert_eq!(result.acknowledged, 0);
    assert_eq!(server.platform_mut().calls, 1);
    assert!(t.is_empty(Queue::P2aAcknowledgement).unwrap());
}

#[test]
fn failed_doorbell_never_replays_already_published_ack() {
    let mut t = transport();
    t.enqueue(Queue::A2pRequest, &side_effect(DOORBELL))
        .unwrap();
    let mut server = Server::<_, 256>::new(
        identity(),
        Hardware {
            fail_doorbell: true,
            ..Hardware::default()
        },
    )
    .unwrap();
    let result = server.poll(&mut t, 1).unwrap();
    assert_eq!(result.doorbell_error, Some(Status::HardwareFault));
    assert_eq!(result.acknowledged, 1);
    assert!(!server.has_pending_ack());
    server.poll(&mut t, 1).unwrap();
    assert_eq!(server.platform_mut().calls, 1);
    assert_eq!(server.platform_mut().doorbells, 1);
    let mut output = [0; 256];
    t.dequeue(Queue::P2aAcknowledgement, &mut output).unwrap();
    assert_eq!(
        t.dequeue(Queue::P2aAcknowledgement, &mut output),
        Err(Status::Io)
    );
}

struct Coherent;
impl CacheOps for Coherent {
    fn invalidate(&mut self, _: *mut u8, _: usize) {}
    fn clean(&mut self, _: *mut u8, _: usize) {}
    fn acquire(&mut self) {
        std::sync::atomic::fence(std::sync::atomic::Ordering::Acquire);
    }
    fn release(&mut self) {
        std::sync::atomic::fence(std::sync::atomic::Ordering::Release);
    }
}
#[repr(align(256))]
struct Region([u8; 16384]);
#[test]
fn concrete_mapped_memory_server_round_trip() {
    let mut region = Region([0xaa; 16384]);
    let ptr = region.0.as_mut_ptr();
    // SAFETY: aligned exclusive backing memory and coherent single-thread host fixture.
    let mapped = unsafe { MappedMemory::new(ptr, 16384, Coherent) }.unwrap();
    let mut t = Transport::new(mapped, layout()).unwrap();
    t.initialize().unwrap();
    t.enqueue(Queue::A2pRequest, &slot(0x1234)).unwrap();
    let mut server = Server::<_, 256>::new(identity(), Hardware::default()).unwrap();
    assert_eq!(server.poll(&mut t, 1).unwrap().acknowledged, 1);
    let mut output = [0; 256];
    t.dequeue(Queue::P2aAcknowledgement, &mut output).unwrap();
    assert_eq!(
        &output[..16],
        &[1, 0, 4, 2, 8, 0, 0x34, 0x12, 0, 0, 0, 0, 0, 0, 1, 0]
    );
    let mut mapped = t.into_memory();
    assert_eq!(mapped.read_index(1), Err(Status::InvalidAddress));
    assert_eq!(mapped.write(16384, &[1]), Err(Status::BadRange));
    // SAFETY: deliberately invalid alignment is rejected before any memory access.
    assert!(unsafe { MappedMemory::new(ptr.add(1), 10, Coherent) }.is_err());
}

#[test]
fn many_wrap_cycles_match_bounded_fifo_reference_model() {
    use std::collections::VecDeque;
    let mut model = VecDeque::new();
    let mut t = transport();
    let mut random = 42u32;
    for _ in 0..10000 {
        random = random.wrapping_mul(1664525).wrapping_add(1013904223);
        if random & 0x80000000 == 0 {
            let token = random as u16;
            let result = t.enqueue(Queue::A2pRequest, &slot(token));
            if model.len() == 13 {
                assert_eq!(result, Err(Status::Io));
            } else {
                result.unwrap();
                model.push_back(token);
            }
        } else {
            let mut output = [0; 256];
            let result = t.dequeue(Queue::A2pRequest, &mut output);
            if let Some(token) = model.pop_front() {
                result.unwrap();
                assert_eq!(Header::read(&output).unwrap().token.get(), token);
            } else {
                assert_eq!(result, Err(Status::Io));
            }
        }
        assert_eq!(t.is_empty(Queue::A2pRequest).unwrap(), model.is_empty());
        assert_eq!(t.is_full(Queue::A2pRequest).unwrap(), model.len() == 13);
    }
}
