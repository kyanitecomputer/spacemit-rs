//! Volatile memory is not a cache policy. These adapters are ONLY for separately
//! proven noncacheable shared mappings; vendor RT24 fence-only cache stubs do
//! not prove that property. The simulator uses aligned ordinary host storage.
use core::sync::atomic::{Ordering, compiler_fence};
use spacemit_ipc::{Access, Error, Region, Result, TransportIo};

pub fn publication_barrier() {
    compiler_fence(Ordering::SeqCst);
    #[cfg(any(target_arch = "riscv32", target_arch = "riscv64"))]
    unsafe {
        core::arch::asm!("fence iorw, iorw", options(nostack));
    }
    #[cfg(not(any(target_arch = "riscv32", target_arch = "riscv64")))]
    core::sync::atomic::fence(Ordering::SeqCst);
    compiler_fence(Ordering::SeqCst);
}

pub struct NoncacheableIo<N> {
    regions: [Region; 4],
    notify: N,
}
impl<N: FnMut(u32)> NoncacheableIo<N> {
    /// # Safety
    /// All regions must remain mapped, noncacheable on the remote processor,
    /// readable/writable, with correct host/remote aliases and SPSC ownership.
    /// Host cache policy must separately maintain visibility. No Rust reference
    /// may alias peer-owned storage. Notification must queue guaranteed retries.
    pub unsafe fn new(regions: [Region; 4], notify: N) -> Self {
        Self { regions, notify }
    }
    fn pointer(&self, access: Access, len: usize, alignment: usize) -> Result<*mut u8> {
        if access.len != len || len == 0 {
            return Err(Error::Region);
        }
        let matched = self
            .regions
            .iter()
            .any(|r| r.translate(access.wire, len).is_ok_and(|a| a == access));
        let address = access.remote_address()?;
        if !matched || address == 0 || address % alignment != 0 {
            return Err(Error::Region);
        }
        Ok(address as *mut u8)
    }
}
impl<N: FnMut(u32)> TransportIo for NoncacheableIo<N> {
    fn read(&mut self, access: Access, out: &mut [u8]) -> Result<()> {
        let pointer = self.pointer(access, out.len(), 1)?;
        for (i, byte) in out.iter_mut().enumerate() {
            *byte = unsafe { pointer.add(i).read_volatile() };
        }
        Ok(())
    }
    fn write(&mut self, access: Access, bytes: &[u8]) -> Result<()> {
        let pointer = self.pointer(access, bytes.len(), 1)?;
        for (i, byte) in bytes.iter().enumerate() {
            unsafe { pointer.add(i).write_volatile(*byte) };
        }
        Ok(())
    }
    fn load_le16(&mut self, access: Access) -> Result<u16> {
        let pointer = self.pointer(access, 2, 2)?;
        Ok(u16::from_le(unsafe {
            pointer.cast::<u16>().read_volatile()
        }))
    }
    fn store_le16(&mut self, access: Access, value: u16) -> Result<()> {
        let pointer = self.pointer(access, 2, 2)?;
        unsafe { pointer.cast::<u16>().write_volatile(value.to_le()) };
        Ok(())
    }
    // Legitimate no-ops ONLY under new()'s unsafe noncacheable mapping contract.
    fn invalidate(&mut self, _: Access) {}
    fn clean(&mut self, _: Access) {}
    fn acquire(&mut self) {
        publication_barrier();
    }
    fn release(&mut self) {
        publication_barrier();
    }
    fn full_barrier(&mut self) {
        publication_barrier();
    }
    fn notify(&mut self, id: u32) {
        (self.notify)(id);
    }
}

pub struct NoncacheableCache {
    _private: (),
}
impl NoncacheableCache {
    /// # Safety
    /// The entire RPMI region must be proven noncacheable, mapped and isolated
    /// on both processors or host maintenance supplied separately. A CPU fence
    /// alone never establishes this property. No board proof is shipped.
    pub unsafe fn new() -> Self {
        Self { _private: () }
    }
}
impl spacemit_rpmi::transport::CacheOps for NoncacheableCache {
    fn invalidate(&mut self, _: *mut u8, _: usize) {}
    fn clean(&mut self, _: *mut u8, _: usize) {}
    fn acquire(&mut self) {
        publication_barrier();
    }
    fn release(&mut self) {
        publication_barrier();
    }
}
