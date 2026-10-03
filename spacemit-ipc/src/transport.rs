use crate::wire::*;
use zerocopy::{FromBytes, FromZeros, IntoBytes};

pub const DESC_OFFSET: usize = 0;
pub const AVAIL_OFFSET: usize = ENTRIES * 16;
pub const USED_OFFSET: usize = 8192;
/// vring_size(256,4096), including the two event fields (not negotiated).
pub const RING_SIZE: usize = USED_OFFSET + 4 + ENTRIES * 8 + 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Region,
    Resource,
    NotReady,
    Features,
    Index,
    Descriptor,
    Chain,
    Overlap,
    Header,
    Endpoint,
    NameService,
    NoBuffer,
    OutputTooSmall,
    PayloadTooLarge,
    Io,
    Stopped,
}
pub type Result<T> = core::result::Result<T, Error>;

/// A wire address is never a pointer. Each mapping specifies both address views.
/// Ring/resource wire addresses are DAs; descriptor wire addresses are whatever
/// DMA/bus view the matched Linux configuration uses (possibly different DAs).
#[derive(Clone, Copy, Debug)]
pub struct Region {
    wire: u64,
    host: u64,
    remote: u64,
    len: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Access {
    pub wire: u64,
    pub host: u64,
    pub remote: u64,
    pub len: usize,
}
impl Access {
    /// Checked conversion for callback implementations which use native pointers.
    /// This does not establish validity of a pointer or permit dereferencing it.
    pub fn remote_address(self) -> Result<usize> {
        let address = usize::try_from(self.remote).map_err(|_| Error::Region)?;
        address.checked_add(self.len).ok_or(Error::Region)?;
        Ok(address)
    }
}
impl Region {
    pub fn new(wire: u64, host: u64, remote: u64, len: usize) -> Result<Self> {
        if len == 0
            || [wire, host, remote]
                .iter()
                .any(|base| base.checked_add(len as u64).is_none())
        {
            return Err(Error::Region);
        }
        Ok(Self {
            wire,
            host,
            remote,
            len,
        })
    }
    pub fn translate(self, addr: u64, len: usize) -> Result<Access> {
        let offset = addr.checked_sub(self.wire).ok_or(Error::Region)?;
        if len == 0 || offset.checked_add(len as u64).ok_or(Error::Region)? > self.len as u64 {
            return Err(Error::Region);
        }
        Ok(Access {
            wire: addr,
            host: self.host + offset,
            remote: self.remote + offset,
            len,
        })
    }
    fn at(self, offset: usize, len: usize) -> Result<Access> {
        self.translate(
            self.wire.checked_add(offset as u64).ok_or(Error::Region)?,
            len,
        )
    }
    fn overlaps(self, other: Self) -> bool {
        overlaps(self.wire, self.len, other.wire, other.len)
            || overlaps(self.host, self.len, other.host, other.len)
            || overlaps(self.remote, self.len, other.remote, other.len)
    }
}
fn overlaps(a: u64, al: usize, b: u64, bl: usize) -> bool {
    a < b + bl as u64 && b < a + al as u64
}

/// Implement with bounded volatile/shared-memory copies, never long-lived Rust
/// references to host-owned bytes. Every call is synchronous. Cache callbacks
/// must complete maintenance before returning, including on uncached mappings
/// where they may be no-ops. acquire/release require CPU AND compiler ordering.
/// The firmware must serialize calls; the host owns avail/descriptors until used
/// publication and must not mutate offered descriptors/buffers during access.
/// This does not provide isolation against a concurrently malicious DMA master.
pub trait TransportIo {
    fn read(&mut self, access: Access, out: &mut [u8]) -> Result<()>;
    fn write(&mut self, access: Access, bytes: &[u8]) -> Result<()>;
    /// One aligned, indivisible 16-bit shared-memory load, converted from LE.
    /// A pair of byte loads can tear an index at rollover and is not sufficient.
    fn load_le16(&mut self, access: Access) -> Result<u16>;
    /// One aligned, indivisible 16-bit shared-memory store, converted to LE.
    fn store_le16(&mut self, access: Access, value: u16) -> Result<()>;
    fn invalidate(&mut self, access: Access);
    fn clean(&mut self, access: Access);
    fn acquire(&mut self);
    fn release(&mut self);
    /// Full CPU AND compiler shared-memory barrier, including store→load
    /// ordering. Prior used-index publication must be visible before the
    /// subsequent suppression-flag load (as in OpenAMP's seq_cst kick fence).
    /// Separate release/acquire fences or cache-only maintenance are insufficient.
    fn full_barrier(&mut self);
    /// IDs from the host-patched resource table, not an arbitrary ring number.
    /// Must enqueue/complete the doorbell or arrange a guaranteed retry.
    fn notify(&mut self, notify_id: u32);
}

#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub resource: Region,
    /// Remote TX = ring0 (Linux RX); remote RX = ring1 (Linux TX).
    pub rings: [Region; 2],
    pub buffers: Region,
}

#[derive(Clone, Copy)]
struct Queue {
    avail: u16,
    used: u16,
}
#[derive(Clone, Copy)]
struct Offered {
    desc: Descriptor,
    head: u16,
}

/// Roughly 10 KiB of bounded validation scratch lives in the object, not heap.
/// Reserve it statically and provide adequate stack for initialization/copies.
/// Fresh queues only; reload/hibernation/reset requires platform quiescence and
/// reconstruction. IO failure is fail-stopped because writes may be partial.
pub struct Rpmsg {
    config: Config,
    queues: [Queue; 2],
    offered: [Offered; ENTRIES * 2],
    notify: [u32; 2],
    ns: bool,
    stopped: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Message {
    pub src: u32,
    pub dst: u32,
    pub len: usize,
}

/// Addresses below 1024 are reserved by OpenAMP. Selection/allocation of local
/// addresses and routing among endpoints are the application's responsibility.
#[derive(Clone, Copy, Debug)]
pub struct Endpoint<'a> {
    pub addr: u32,
    pub name: &'a str,
}
impl<'a> Endpoint<'a> {
    pub fn new(addr: u32, name: &'a str) -> Result<Self> {
        if addr < 1024
            || addr == ADDR_ANY
            || name.is_empty()
            || name.len() >= 32
            || name.as_bytes().contains(&0)
        {
            return Err(Error::Endpoint);
        }
        Ok(Self { addr, name })
    }
}

impl Rpmsg {
    pub fn new(config: Config, io: &mut impl TransportIo) -> Result<Self> {
        let regions = [
            config.resource,
            config.rings[0],
            config.rings[1],
            config.buffers,
        ];
        for (i, region) in regions.iter().enumerate() {
            for other in &regions[..i] {
                if region.overlaps(*other) {
                    return Err(Error::Overlap);
                }
            }
        }
        for region in config.rings {
            if region.wire > u32::MAX as u64
                || region.wire % ALIGN as u64 != 0
                || region.host % 2 != 0
                || region.remote % 2 != 0
                || region.len < RING_SIZE
            {
                return Err(Error::Region);
            }
        }
        if config.resource.len < 256 {
            return Err(Error::Region);
        }
        let table = resource_snapshot(config.resource, io)?;
        validate_table(&table, config)?;
        for ring in config.rings {
            if read_u16(io, ring.at(USED_OFFSET + 2, 2)?)? != 0 {
                return Err(Error::Index);
            }
        }
        Ok(Self {
            config,
            queues: [Queue { avail: 0, used: 0 }; 2],
            offered: [Offered {
                desc: Descriptor::new_zeroed(),
                head: 0,
            }; ENTRIES * 2],
            notify: [
                table.vrings[0].notify_id.get(),
                table.vrings[1].notify_id.get(),
            ],
            ns: table.vdev.negotiated_features.get() & 1 != 0,
            stopped: false,
        })
    }
    /// Nonblocking copy-out; on OutputTooSmall the descriptor remains offered.
    /// Malformed input is rejected without used publication, so callers must
    /// diagnose/reset a hostile queue rather than busy-spin on the same error.
    pub fn receive(&mut self, io: &mut impl TransportIo, out: &mut [u8]) -> Result<Message> {
        let result = self.receive_inner(io, out);
        self.io_result(result)
    }
    fn receive_inner(&mut self, io: &mut impl TransportIo, out: &mut [u8]) -> Result<Message> {
        let offered = self.prepare(io, 1)?;
        let len = offered.desc.len.get() as usize;
        let buffer = self
            .config
            .buffers
            .translate(offered.desc.addr.get(), len)?;
        let mut bytes = [0; HEADER_SIZE];
        read_shared(
            io,
            Access {
                len: HEADER_SIZE,
                ..buffer
            },
            &mut bytes,
        )?;
        let header = RpmsgHeader::read_from_bytes(&bytes).map_err(|_| Error::Header)?;
        let payload_len = header.len.get() as usize;
        if header.flags.get() != 0
            || header.reserved.get() != 0
            || payload_len > MAX_PAYLOAD
            || payload_len > len - HEADER_SIZE
        {
            return Err(Error::Header);
        }
        if header.src.get() == ADDR_ANY || header.dst.get() == ADDR_ANY {
            return Err(Error::Endpoint);
        }
        if payload_len > out.len() {
            return Err(Error::OutputTooSmall);
        }
        if payload_len != 0 {
            read_shared(
                io,
                self.config
                    .buffers
                    .translate(buffer.wire + HEADER_SIZE as u64, payload_len)?,
                &mut out[..payload_len],
            )?;
        }
        self.complete(io, 1, offered)?;
        Ok(Message {
            src: header.src.get(),
            dst: header.dst.get(),
            len: payload_len,
        })
    }
    pub fn send(
        &mut self,
        io: &mut impl TransportIo,
        src: u32,
        dst: u32,
        payload: &[u8],
    ) -> Result<()> {
        if payload.len() > MAX_PAYLOAD {
            return Err(Error::PayloadTooLarge);
        }
        if src == ADDR_ANY || dst == ADDR_ANY {
            return Err(Error::Endpoint);
        }
        let result = self.send_inner(io, src, dst, payload);
        self.io_result(result)
    }
    fn send_inner(
        &mut self,
        io: &mut impl TransportIo,
        src: u32,
        dst: u32,
        payload: &[u8],
    ) -> Result<()> {
        let offered = self.prepare(io, 0)?;
        if HEADER_SIZE + payload.len() > offered.desc.len.get() as usize {
            return Err(Error::OutputTooSmall);
        }
        let header = RpmsgHeader {
            src: src.into(),
            dst: dst.into(),
            reserved: 0.into(),
            len: (payload.len() as u16).into(),
            flags: 0.into(),
        };
        let addr = offered.desc.addr.get();
        write_shared(
            io,
            self.config.buffers.translate(addr, HEADER_SIZE)?,
            header.as_bytes(),
        )?;
        if !payload.is_empty() {
            write_shared(
                io,
                self.config
                    .buffers
                    .translate(addr + HEADER_SIZE as u64, payload.len())?,
                payload,
            )?;
        }
        self.complete(io, 0, offered)
    }
    pub fn reply(
        &mut self,
        io: &mut impl TransportIo,
        endpoint: Endpoint<'_>,
        request: Message,
        payload: &[u8],
    ) -> Result<()> {
        Endpoint::new(endpoint.addr, endpoint.name)?;
        if request.dst != endpoint.addr || request.src == NS_ADDR || request.src == ADDR_ANY {
            return Err(Error::Endpoint);
        }
        self.send(io, endpoint.addr, request.src, payload)
    }
    /// Do not announce the K1 PM name unless real PM behavior is implemented.
    pub fn announce(
        &mut self,
        io: &mut impl TransportIo,
        endpoint: Endpoint<'_>,
        destroy: bool,
    ) -> Result<()> {
        Endpoint::new(endpoint.addr, endpoint.name)?;
        if !self.ns {
            return Err(Error::Features);
        }
        let mut ns = NameService::new_zeroed();
        ns.name[..endpoint.name.len()].copy_from_slice(endpoint.name.as_bytes());
        ns.addr.set(endpoint.addr);
        ns.flags.set(u32::from(destroy));
        self.send(io, endpoint.addr, NS_ADDR, ns.as_bytes())
    }
    fn io_result<T>(&mut self, result: Result<T>) -> Result<T> {
        if matches!(result, Err(Error::Io)) {
            self.stopped = true;
        }
        result
    }
    /// Snapshot and validate ALL currently pending descriptors, including the
    /// other ring, before touching payload or writing used metadata. Direct
    /// single-buffer descriptors are the Linux RPMsg/OpenAMP baseline; NEXT and
    /// INDIRECT are rejected rather than traversed (no chain loop can occur).
    fn prepare(&mut self, io: &mut impl TransportIo, wanted: usize) -> Result<Offered> {
        if self.stopped {
            return Err(Error::Stopped);
        }
        let table = resource_snapshot(self.config.resource, io)?;
        validate_table(&table, self.config)?;
        if self.notify
            != [
                table.vrings[0].notify_id.get(),
                table.vrings[1].notify_id.get(),
            ]
            || self.ns != (table.vdev.negotiated_features.get() & 1 != 0)
        {
            return Err(Error::Resource);
        }
        let mut counts = [0; 2];
        for q in 0..2 {
            let ring = self.config.rings[q];
            let flags = read_u16(io, ring.at(AVAIL_OFFSET, 2)?)?;
            if flags & !1 != 0 {
                return Err(Error::Descriptor);
            }
            let idx = read_u16(io, ring.at(AVAIL_OFFSET + 2, 2)?)?;
            counts[q] = idx.wrapping_sub(self.queues[q].avail) as usize;
            if counts[q] > ENTRIES {
                return Err(Error::Index);
            }
            if read_u16(io, ring.at(USED_OFFSET + 2, 2)?)? != self.queues[q].used {
                return Err(Error::Index);
            }
            for n in 0..counts[q] {
                let slot = self.queues[q].avail.wrapping_add(n as u16) as usize % ENTRIES;
                let head = read_u16(io, ring.at(AVAIL_OFFSET + 4 + slot * 2, 2)?)?;
                if head as usize >= ENTRIES {
                    return Err(Error::Descriptor);
                }
                let mut bytes = [0; 16];
                read_shared(
                    io,
                    ring.at(DESC_OFFSET + head as usize * 16, 16)?,
                    &mut bytes,
                )?;
                let desc = Descriptor::read_from_bytes(&bytes).map_err(|_| Error::Descriptor)?;
                if desc.flags.get() & (1 | 4) != 0 {
                    return Err(Error::Chain);
                }
                if desc.flags.get() != if q == 0 { 2 } else { 0 } {
                    return Err(Error::Descriptor);
                }
                let len = desc.len.get() as usize;
                if !(HEADER_SIZE..=BUFFER_SIZE).contains(&len) {
                    return Err(Error::Descriptor);
                }
                self.config.buffers.translate(desc.addr.get(), len)?;
                let current = Offered { desc, head };
                for previous in &self.offered[q * ENTRIES..q * ENTRIES + n] {
                    if previous.head == head {
                        return Err(Error::Descriptor);
                    }
                }
                for (other_q, other_count) in counts.iter().enumerate().take(q + 1) {
                    let end = if other_q == q { n } else { *other_count };
                    for previous in &self.offered[other_q * ENTRIES..other_q * ENTRIES + end] {
                        if overlaps(
                            desc.addr.get(),
                            len,
                            previous.desc.addr.get(),
                            previous.desc.len.get() as usize,
                        ) {
                            return Err(Error::Overlap);
                        }
                    }
                }
                self.offered[q * ENTRIES + n] = current;
            }
        }
        if counts[wanted] == 0 {
            return Err(Error::NoBuffer);
        }
        Ok(self.offered[wanted * ENTRIES])
    }
    fn complete(&mut self, io: &mut impl TransportIo, q: usize, offered: Offered) -> Result<()> {
        let ring = self.config.rings[q];
        let queue = &mut self.queues[q];
        let slot = queue.used as usize % ENTRIES;
        // OpenAMP remote returns descriptor capacity, not header+payload size.
        let element = UsedElement {
            id: (offered.head as u32).into(),
            len: offered.desc.len,
        };
        write_shared(
            io,
            ring.at(USED_OFFSET + 4 + slot * 8, 8)?,
            element.as_bytes(),
        )?;
        io.release();
        let next = queue.used.wrapping_add(1);
        let index = ring.at(USED_OFFSET + 2, 2)?;
        io.store_le16(index, next).map_err(|_| Error::Io)?;
        io.clean(index);
        // Order publication against the suppression read so host rearming
        // cannot miss both the new used index and its required notification.
        io.full_barrier();
        queue.used = next;
        queue.avail = queue.avail.wrapping_add(1);
        let flags = read_u16(io, ring.at(AVAIL_OFFSET, 2)?)?;
        if flags & 1 == 0 {
            io.notify(self.notify[q]);
        }
        Ok(())
    }
}

/// Decode an NS payload copied by receive(). No implicit endpoint registration.
pub fn discovery(message: Message, payload: &[u8]) -> Result<NameService> {
    if message.dst != NS_ADDR || message.len != 40 || payload.len() != 40 {
        return Err(Error::NameService);
    }
    let ns = NameService::read_from_bytes(payload).map_err(|_| Error::NameService)?;
    if ns.addr.get() != message.src
        || ns.addr.get() < 1024
        || ns.addr.get() == ADDR_ANY
        || ns.flags.get() > 1
        || ns.name[0] == 0
        || !ns.name.contains(&0)
    {
        return Err(Error::NameService);
    }
    Ok(ns)
}
fn read_shared(io: &mut impl TransportIo, access: Access, out: &mut [u8]) -> Result<()> {
    io.invalidate(access);
    io.acquire();
    io.read(access, out).map_err(|_| Error::Io)?;
    io.acquire();
    Ok(())
}
fn write_shared(io: &mut impl TransportIo, access: Access, bytes: &[u8]) -> Result<()> {
    io.write(access, bytes).map_err(|_| Error::Io)?;
    io.clean(access);
    Ok(())
}
fn read_u16(io: &mut impl TransportIo, access: Access) -> Result<u16> {
    io.invalidate(access);
    io.acquire();
    let value = io.load_le16(access).map_err(|_| Error::Io)?;
    io.acquire();
    Ok(value)
}
/// Cache-ordered copy of the host-patchable table. This only decodes bytes;
/// Rpmsg::new checks layout, negotiated features, status and configured mappings.
pub fn resource_snapshot(region: Region, io: &mut impl TransportIo) -> Result<ResourceTable> {
    let mut bytes = [0; 256];
    read_shared(io, region.at(0, 256)?, &mut bytes)?;
    ResourceTable::read_from_bytes(&bytes).map_err(|_| Error::Resource)
}
fn validate_table(table: &ResourceTable, config: Config) -> Result<()> {
    if table.version.get() != 1
        || table.num.get() != 1
        || table.reserved.iter().any(|x| x.get() != 0)
        || table.offsets[0].get() != 48
        || table.offsets[1..].iter().any(|x| x.get() != 0)
        || table.vdev.kind.get() != 3
        || table.vdev.id.get() != 7
        || table.vdev.config_len.get() != 0
        || table.vdev.num_vrings != 2
        || table.vdev.reserved != [0; 2]
    {
        return Err(Error::Resource);
    }
    // DRIVER_OK=4, FAILED=128, DEVICE_NEEDS_RESET=64. FEATURES_OK is not
    // required by the legacy OpenAMP/Linux RPMsg negotiation used here.
    // Before DRIVER_OK, K1's C initial gfeatures=2 is not negotiated yet.
    if table.vdev.status & 0xc0 != 0 || table.vdev.status & 4 == 0 {
        return Err(Error::NotReady);
    }
    if table.vdev.device_features.get() != 1 || table.vdev.negotiated_features.get() & !1 != 0 {
        return Err(Error::Features);
    }
    for (q, ring) in table.vrings.iter().enumerate() {
        if ring.da.get() == ADDR_ANY
            || ring.da.get() as u64 != config.rings[q].wire
            || ring.align.get() != ALIGN
            || ring.num.get() != ENTRIES as u32
            || ring.reserved.get() != 0
            || ring.notify_id.get() == ADDR_ANY
        {
            return Err(Error::Resource);
        }
    }
    if table.vrings[0].notify_id == table.vrings[1].notify_id {
        return Err(Error::Resource);
    }
    Ok(())
}
