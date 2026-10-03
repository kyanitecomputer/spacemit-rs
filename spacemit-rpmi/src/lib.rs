#![no_std]
#![doc = include_str!("../README.md")]
pub mod platform;
mod services;
pub mod transport;
pub mod wire;
use platform::Platform;
pub use services::Identity;
use transport::{Queue, SharedMemory, Transport};
use wire::{DOORBELL, HEADER_SIZE, Header, MessageType, Status};
use zerocopy::IntoBytes;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RequestOutcome {
    Ignored,
    Posted,
    Acknowledgement { doorbell: bool },
}

/// Process a complete LE transport slot into a caller-owned response slot.
/// Normal requests retain group/service/token, posted requests never ACK. Invalid
/// lengths/flags produce INVALID_PARAM for normal requests. ACKs/notifications and
/// unknown message types on the request queue are ignored like vendor C. Unknown
/// groups produce NOTSUPP rather than C's silent drop (avoids host timeout).
/// Extra request bytes are ignored, matching C's minimum-length service contract.
pub fn process_request<P: Platform>(
    identity: Identity<'_>,
    platform: &mut P,
    request: &[u8],
    response: &mut [u8],
) -> Result<RequestOutcome, Status> {
    if response.len() < 64
        || request.len() != response.len()
        || response.len() - HEADER_SIZE > u16::MAX as usize
        || identity.platform_info.len() > response.len() - 16
    {
        return Err(Status::InvalidParameter);
    }
    let header = Header::read(request)?;
    let posted = match header.message_type() {
        Some(MessageType::NormalRequest) => false,
        Some(MessageType::PostedRequest) => true,
        _ => return Ok(RequestOutcome::Ignored),
    };
    response.fill(0);
    let length = header.length.get() as usize;
    let malformed = length > request.len() - HEADER_SIZE || header.flags & !0x0f != 0;
    let response_len = if malformed {
        wire::put(
            &mut response[HEADER_SIZE..],
            0,
            Status::InvalidParameter.wire(),
        )?;
        4
    } else {
        services::dispatch(
            identity,
            platform,
            header.group.get(),
            header.service,
            &request[HEADER_SIZE..HEADER_SIZE + length],
            &mut response[HEADER_SIZE..],
        )
    };
    if posted {
        return Ok(RequestOutcome::Posted);
    }
    let ack = Header::new(
        header.group.get(),
        header.service,
        MessageType::Acknowledgement as u8,
        response_len as u16,
        header.token.get(),
    );
    response[..HEADER_SIZE].copy_from_slice(ack.as_bytes());
    Ok(RequestOutcome::Acknowledgement {
        doorbell: header.flags & DOORBELL != 0,
    })
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PollReport {
    /// Dequeued requests (including ignored/malformed messages).
    pub processed: usize,
    pub acknowledged: usize,
    /// Pending ACK could not be published. Call again after host drains the queue.
    pub blocked: bool,
    /// ACK is already visible; notification failed. Never re-execute the request.
    pub doorbell_error: Option<Status>,
}

/// Bounded request loop with two inline slots and one retained ACK. One instance
/// must own the A2P consumer and P2A ACK producer roles; serialize same-side access.
/// No spinning on a full ACK queue, no allocator, no destructive implicit reset.
pub struct Server<'a, P, const SLOT: usize> {
    identity: Identity<'a>,
    platform: P,
    request: [u8; SLOT],
    ack: [u8; SLOT],
    pending: bool,
    doorbell: bool,
}
impl<'a, P: Platform, const SLOT: usize> Server<'a, P, SLOT> {
    pub fn new(identity: Identity<'a>, platform: P) -> Result<Self, Status> {
        if SLOT < 64
            || !SLOT.is_power_of_two()
            || SLOT - HEADER_SIZE > u16::MAX as usize
            || identity.platform_info.len() > SLOT - 16
        {
            return Err(Status::InvalidParameter);
        }
        Ok(Self {
            identity,
            platform,
            request: [0; SLOT],
            ack: [0; SLOT],
            pending: false,
            doorbell: false,
        })
    }
    pub fn platform_mut(&mut self) -> &mut P {
        &mut self.platform
    }
    pub fn has_pending_ack(&self) -> bool {
        self.pending
    }
    /// Run after mailbox wakeup or from polling. At most `budget` requests are
    /// dequeued; a previously retained ACK is retried even with zero budget.
    /// Transport errors propagate. Keep this server alive across retries: requests
    /// with side effects must not be replayed after ACK saturation or I/O failure.
    pub fn poll<M: SharedMemory>(
        &mut self,
        transport: &mut Transport<M>,
        budget: usize,
    ) -> Result<PollReport, Status> {
        if transport.layout().slot_size() != SLOT {
            return Err(Status::InvalidParameter);
        }
        let mut report = PollReport::default();
        loop {
            if self.pending {
                match transport.enqueue(Queue::P2aAcknowledgement, &self.ack) {
                    Err(Status::Io) => {
                        report.blocked = true;
                        break;
                    }
                    Err(error) => return Err(error),
                    Ok(()) => {
                        self.pending = false;
                        report.acknowledged += 1;
                        if self.doorbell
                            && services::available(
                                self.identity,
                                &self.platform,
                                wire::Group::SystemMsi,
                            )
                            && let Err(error) = self.platform.notify_p2a()
                        {
                            report.doorbell_error = Some(error);
                            break;
                        }
                    }
                }
            }
            if report.processed == budget {
                break;
            }
            match transport.dequeue(Queue::A2pRequest, &mut self.request) {
                Err(Status::Io) => break,
                Err(error) => return Err(error),
                Ok(()) => {}
            }
            report.processed += 1;
            if let RequestOutcome::Acknowledgement { doorbell } = process_request(
                self.identity,
                &mut self.platform,
                &self.request,
                &mut self.ack,
            )? {
                self.pending = true;
                self.doorbell = doorbell;
            }
        }
        Ok(report)
    }
}
