#![no_std]
//! Integrated service loop and concrete shared-memory adapter, shared by linked
//! firmware and the host simulator. No physical management operations exist.
pub mod contract;
#[cfg(all(
    feature = "board",
    any(target_arch = "riscv32", target_arch = "riscv64")
))]
pub mod entry;
pub mod io;
pub mod trap;
use spacemit_ipc::wire::MAX_PAYLOAD;
use spacemit_ipc::{Config, Endpoint, Error, Message, Rpmsg, TransportIo};

/// One copied request survives TX backpressure. PM words never receive an echo.
pub struct Echo {
    transport: Rpmsg,
    endpoint: Endpoint<'static>,
    announced: bool,
    pending: Option<Message>,
    bytes: [u8; MAX_PAYLOAD],
}
impl Echo {
    pub fn new(config: Config, io: &mut impl TransportIo) -> Result<Self, Error> {
        Ok(Self {
            transport: Rpmsg::new(config, io)?,
            endpoint: Endpoint::new(1024, "rust-echo")?,
            announced: false,
            pending: None,
            bytes: [0; MAX_PAYLOAD],
        })
    }
    /// Bounded thread-context work. Errors other than backpressure fail closed.
    pub fn poll(&mut self, io: &mut impl TransportIo) -> Result<(), Error> {
        if !self.announced {
            match self.transport.announce(io, self.endpoint, false) {
                Ok(()) => self.announced = true,
                Err(Error::NoBuffer) => return Ok(()),
                Err(e) => return Err(e),
            }
        }
        for _ in 0..8 {
            if self.pending.is_none() {
                match self.transport.receive(io, &mut self.bytes) {
                    Ok(message) => {
                        if message.dst != self.endpoint.addr {
                            continue;
                        }
                        let bytes = &self.bytes[..message.len];
                        // K1 management is deliberately NOT provided by echo.
                        if bytes == b"pwr_management" || bytes == b"$" {
                            continue;
                        }
                        self.pending = Some(message);
                    }
                    Err(Error::NoBuffer) => break,
                    Err(e) => return Err(e),
                }
            }
            let message = self.pending.unwrap();
            match self
                .transport
                .reply(io, self.endpoint, message, &self.bytes[..message.len])
            {
                Ok(()) => self.pending = None,
                Err(Error::NoBuffer) => break,
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

/// Base discovery only. All physical groups are absent, never dummy successes.
pub struct UnsupportedPlatform;
impl spacemit_rpmi::platform::Platform for UnsupportedPlatform {}

/// Lab identity, not assigned production identity and not vendor librpmi ID 0.
pub const LAB_IDENTITY: spacemit_rpmi::Identity<'static> = spacemit_rpmi::Identity {
    implementation_id: u32::MAX,
    implementation_version: 0x0001_0000,
    platform_info: b"SpacemiT Rust software lab\0",
    machine_mode: true,
};
