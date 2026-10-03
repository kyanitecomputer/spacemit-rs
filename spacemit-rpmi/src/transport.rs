//! Single-producer/single-consumer queues matching vendor `rpmi_transport_shmem.c`.
use crate::wire::{MIN_SLOT_SIZE, Status};
use core::{marker::PhantomData, ptr::NonNull};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(usize)]
pub enum Queue {
    A2pRequest = 0,
    P2aAcknowledgement = 1,
    P2aRequest = 2,
    A2pAcknowledgement = 3,
}

#[derive(Clone, Copy, Debug)]
pub struct Layout {
    slot: usize,
    a2p: usize,
    p2a: usize,
    total: usize,
}
impl Layout {
    /// Sizes include two index slots. `p2a == 0` selects the C two-queue variant.
    pub fn new(slot: usize, a2p: usize, p2a: usize, mapped_size: usize) -> Result<Self, Status> {
        if slot < MIN_SLOT_SIZE || !slot.is_power_of_two() || slot - 8 > u16::MAX as usize {
            return Err(Status::InvalidParameter);
        }
        let valid = |size: usize| size.is_multiple_of(slot) && size / slot >= 4;
        if !valid(a2p) || (p2a != 0 && !valid(p2a)) {
            return Err(Status::InvalidParameter);
        }
        let total = a2p
            .checked_add(p2a)
            .and_then(|v| v.checked_mul(2))
            .ok_or(Status::BadRange)?;
        // Vendor queue sizes, shared-memory size and index arithmetic are u32.
        if total > mapped_size || total > u32::MAX as usize {
            return Err(Status::BadRange);
        }
        Ok(Self {
            slot,
            a2p,
            p2a,
            total,
        })
    }
    pub fn slot_size(self) -> usize {
        self.slot
    }
    pub fn size(self) -> usize {
        self.total
    }
    pub fn has_p2a_channel(self) -> bool {
        self.p2a != 0
    }
    pub fn queue(self, queue: Queue) -> Result<(usize, usize), Status> {
        Ok(match queue {
            Queue::A2pRequest => (0, self.a2p),
            Queue::P2aAcknowledgement => (self.a2p, self.a2p),
            Queue::P2aRequest if self.p2a != 0 => (2 * self.a2p, self.p2a),
            Queue::A2pAcknowledgement if self.p2a != 0 => (2 * self.a2p + self.p2a, self.p2a),
            _ => return Err(Status::NotSupported),
        })
    }
}

/// Memory access adapter. Index accesses must be indivisible aligned 32-bit accesses.
/// Cache hooks cover at least the requested range; fences order accesses against the peer.
/// Implementations must bounds-check accesses and must not retain borrowed buffers.
pub trait SharedMemory {
    fn len(&self) -> usize;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    fn invalidate(&mut self, offset: usize, len: usize);
    fn clean(&mut self, offset: usize, len: usize);
    fn acquire(&mut self);
    fn release(&mut self);
    fn read(&mut self, offset: usize, out: &mut [u8]) -> Result<(), Status>;
    fn write(&mut self, offset: usize, data: &[u8]) -> Result<(), Status>;
    fn read_index(&mut self, offset: usize) -> Result<u32, Status>;
    fn write_index(&mut self, offset: usize, value: u32) -> Result<(), Status>;
}

/// Caller-supplied cache maintenance and architecture/compiler ordering. A coherent
/// mapping still needs real fences. Noncoherent mappings must not use no-op cache hooks.
pub trait CacheOps {
    fn invalidate(&mut self, address: *mut u8, len: usize);
    fn clean(&mut self, address: *mut u8, len: usize);
    fn acquire(&mut self);
    fn release(&mut self);
}

/// Volatile adapter for an externally mapped region; no MMIO register block or HAL dependency.
pub struct MappedMemory<'a, C> {
    base: NonNull<u8>,
    len: usize,
    cache: C,
    lifetime: PhantomData<&'a mut [u8]>,
}
impl<'a, C: CacheOps> MappedMemory<'a, C> {
    /// # Safety
    /// `base..base+len` must remain mapped readable/writable for `'a`, base must be
    /// 32-bit aligned, and the peer must obey SPSC ownership. No Rust references
    /// may alias this storage. Cache maintenance must be valid for the mapping;
    /// slot boundaries must isolate index and data cache lines on both processors.
    pub unsafe fn new(base: *mut u8, len: usize, cache: C) -> Result<Self, Status> {
        let base = NonNull::new(base).ok_or(Status::InvalidAddress)?;
        if !(base.as_ptr() as usize).is_multiple_of(4)
            || len > isize::MAX as usize
            || (base.as_ptr() as usize).checked_add(len).is_none()
        {
            return Err(Status::InvalidAddress);
        }
        Ok(Self {
            base,
            len,
            cache,
            lifetime: PhantomData,
        })
    }
    fn check(&self, offset: usize, len: usize) -> Result<*mut u8, Status> {
        if offset.checked_add(len).is_none_or(|end| end > self.len) {
            return Err(Status::BadRange);
        }
        // SAFETY: constructor establishes valid region, range checked above.
        Ok(unsafe { self.base.as_ptr().add(offset) })
    }
}
impl<C: CacheOps> SharedMemory for MappedMemory<'_, C> {
    fn len(&self) -> usize {
        self.len
    }
    fn invalidate(&mut self, offset: usize, len: usize) {
        if let Ok(p) = self.check(offset, len) {
            self.cache.invalidate(p, len);
        }
    }
    fn clean(&mut self, offset: usize, len: usize) {
        if let Ok(p) = self.check(offset, len) {
            self.cache.clean(p, len);
        }
    }
    fn acquire(&mut self) {
        self.cache.acquire();
    }
    fn release(&mut self) {
        self.cache.release();
    }
    fn read(&mut self, offset: usize, out: &mut [u8]) -> Result<(), Status> {
        let p = self.check(offset, out.len())?;
        for (i, byte) in out.iter_mut().enumerate() {
            // SAFETY: checked mapped region; volatile avoids Rust references to peer storage.
            *byte = unsafe { p.add(i).read_volatile() };
        }
        Ok(())
    }
    fn write(&mut self, offset: usize, data: &[u8]) -> Result<(), Status> {
        let p = self.check(offset, data.len())?;
        for (i, byte) in data.iter().enumerate() {
            // SAFETY: checked mapped region.
            unsafe { p.add(i).write_volatile(*byte) };
        }
        Ok(())
    }
    fn read_index(&mut self, offset: usize) -> Result<u32, Status> {
        let p = self.check(offset, 4)?;
        if !offset.is_multiple_of(4) {
            return Err(Status::InvalidAddress);
        }
        // SAFETY: aligned, bounds checked volatile access to index owned by one producer.
        Ok(u32::from_le(unsafe { p.cast::<u32>().read_volatile() }))
    }
    fn write_index(&mut self, offset: usize, value: u32) -> Result<(), Status> {
        let p = self.check(offset, 4)?;
        if !offset.is_multiple_of(4) {
            return Err(Status::InvalidAddress);
        }
        // SAFETY: aligned, bounds checked; caller serializes same-side queue ownership.
        unsafe { p.cast::<u32>().write_volatile(value.to_le()) };
        Ok(())
    }
}

pub struct Transport<M> {
    memory: M,
    layout: Layout,
}
impl<M: SharedMemory> Transport<M> {
    /// Attach without clearing live queues. Firmware must initialize before host readiness.
    pub fn new(memory: M, layout: Layout) -> Result<Self, Status> {
        if memory.len() < layout.size() {
            return Err(Status::BadRange);
        }
        Ok(Self { memory, layout })
    }
    pub fn layout(&self) -> Layout {
        self.layout
    }
    pub fn into_memory(self) -> M {
        self.memory
    }
    /// Only call while the peer is stopped. Clears the configured queue region like C.
    pub fn initialize(&mut self) -> Result<(), Status> {
        let zero = [0u8; 64];
        for offset in (0..self.layout.size()).step_by(64) {
            self.memory.write(offset, &zero)?;
            self.memory.clean(offset, 64);
        }
        self.memory.release();
        Ok(())
    }
    fn indices(&mut self, queue: Queue) -> Result<(usize, usize, usize, usize), Status> {
        let (base, size) = self.layout.queue(queue)?;
        self.memory.invalidate(base, 4);
        let head = self.memory.read_index(base)? as usize;
        self.memory.invalidate(base + self.layout.slot, 4);
        let tail = self.memory.read_index(base + self.layout.slot)? as usize;
        self.memory.acquire();
        let count = size / self.layout.slot - 2;
        if head >= count || tail >= count {
            return Err(Status::InvalidState);
        }
        Ok((base, count, head, tail))
    }
    pub fn is_empty(&mut self, queue: Queue) -> Result<bool, Status> {
        let (_, _, head, tail) = self.indices(queue)?;
        Ok(head == tail)
    }
    pub fn is_full(&mut self, queue: Queue) -> Result<bool, Status> {
        let (_, count, head, tail) = self.indices(queue)?;
        Ok((tail + 1) % count == head)
    }
    /// Full returns IO, matching C. The caller owns this queue's producer role.
    pub fn enqueue(&mut self, queue: Queue, slot: &[u8]) -> Result<(), Status> {
        if slot.len() != self.layout.slot {
            return Err(Status::InvalidParameter);
        }
        let (base, count, head, tail) = self.indices(queue)?;
        if (tail + 1) % count == head {
            return Err(Status::Io);
        }
        let offset = base + (tail + 2) * self.layout.slot;
        self.memory.write(offset, slot)?;
        self.memory.clean(offset, slot.len());
        self.memory.release();
        self.memory
            .write_index(base + self.layout.slot, ((tail + 1) % count) as u32)?;
        self.memory.clean(base + self.layout.slot, 4);
        self.memory.release();
        Ok(())
    }
    /// Empty returns IO, matching C. The caller owns this queue's consumer role.
    pub fn dequeue(&mut self, queue: Queue, slot: &mut [u8]) -> Result<(), Status> {
        if slot.len() != self.layout.slot {
            return Err(Status::InvalidParameter);
        }
        let (base, count, head, tail) = self.indices(queue)?;
        if head == tail {
            return Err(Status::Io);
        }
        let offset = base + (head + 2) * self.layout.slot;
        self.memory.invalidate(offset, slot.len());
        self.memory.read(offset, slot)?;
        self.memory.acquire();
        self.memory.release();
        self.memory.write_index(base, ((head + 1) % count) as u32)?;
        self.memory.clean(base, 4);
        self.memory.release();
        Ok(())
    }
}
