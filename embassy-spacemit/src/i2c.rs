//! Bounded polling, seven-bit, standard/fast-mode master. No FIFO/DMA/HS,
//! fabricated clock divider, GPIO bus recovery or command-register RMW.
use core::marker::PhantomData;
use embedded_hal::i2c::{ErrorKind, NoAcknowledgeSource, Operation};
#[cfg(feature = "k1-rcpu")]
use spacemit_pac::k1_io::I2c as Registers;
#[cfg(not(feature = "k1-rcpu"))]
use spacemit_pac::k3_io::I2c as Registers;

const START: u32 = 1;
const STOP: u32 = 2;
const NAK: u32 = 4;
const BYTE: u32 = 8;
const TX_EMPTY: u32 = 1 << 19;
const RX_FULL: u32 = 1 << 20;
const STOPPED: u32 = 1 << 26;
const BUSY: u32 = (1 << 15) | (1 << 16) | (1 << 17);
const ARBITRATION: u32 = 1 << 18;
const BUS_ERROR: u32 = 1 << 22;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidAddress,
    InvalidBudget,
    InvalidTimeout,
    Overrun,
    EmptyOperation,
    UnsupportedMode,
    Disabled,
    Busy,
    Timeout,
    Arbitration,
    NoAcknowledge,
    Bus,
    RecoveryRequired,
}
impl embedded_hal::i2c::Error for Error {
    fn kind(&self) -> ErrorKind {
        match self {
            Self::Arbitration => ErrorKind::ArbitrationLoss,
            Self::NoAcknowledge => ErrorKind::NoAcknowledge(NoAcknowledgeSource::Unknown),
            Self::Bus => ErrorKind::Bus,
            Self::Overrun => ErrorKind::Overrun,
            _ => ErrorKind::Other,
        }
    }
}
trait Io {
    fn status(&mut self) -> u32;
    fn acknowledge(&mut self, bits: u32);
    fn command(&mut self, bits: u32);
    fn transmit(&mut self, byte: u8);
    fn receive(&mut self) -> u8;
}
struct PacIo(Registers);
impl Io for PacIo {
    fn status(&mut self) -> u32 {
        #[cfg(feature = "k1-rcpu")]
        {
            self.0.isr().read().0
        }
        #[cfg(not(feature = "k1-rcpu"))]
        {
            self.0.isr_read().read().0
        }
    }
    fn acknowledge(&mut self, bits: u32) {
        self.0.isr_write().write(|v| v.0 = bits & 0xfffc_0000);
        crate::mailbox::mmio_fence();
    }
    fn command(&mut self, bits: u32) {
        crate::mailbox::mmio_fence(); // IDBR/ACK must precede the next command.
        self.0.icr_write().write(|v| v.0 = bits);
        crate::mailbox::mmio_fence(); // Enable-before-status, mask-before-completion.
    }
    fn transmit(&mut self, byte: u8) {
        self.0.idbr_write().write(|v| v.0 = u32::from(byte));
    }
    fn receive(&mut self) -> u8 {
        #[cfg(feature = "k1-rcpu")]
        {
            self.0.idbr().read().0 as u8
        }
        #[cfg(not(feature = "k1-rcpu"))]
        {
            self.0.idbr_read().read().0 as u8
        }
    }
}
struct Master<I> {
    io: I,
    control: u32,
    attempts: u32,
    poisoned: bool,
}
fn inherited_control(value: u32) -> Result<u32, Error> {
    if value & ((1 << 13) | (1 << 14)) != (1 << 13) | (1 << 14) {
        return Err(Error::Disabled);
    }
    if value & (0x1f | (1 << 5) | (1 << 6) | (1 << 7) | (1 << 9) | (7 << 10)) != 0 {
        return Err(Error::UnsupportedMode);
    }
    // Retain documented clock-mode/unit settings, not stale commands or IRQs.
    // Enable master-stop detection so STOP completion can be observed by polling.
    Ok((value & ((1 << 8) | (1 << 13) | (1 << 14) | (1 << 16) | (1 << 17) | (1 << 21))) | STOPPED)
}
impl<I: Io> Master<I> {
    fn wait(&mut self, remaining: &mut u32, ready: u32, transmitting: bool) -> Result<u32, Error> {
        while *remaining != 0 {
            *remaining -= 1;
            let status = self.io.status();
            if status & ARBITRATION != 0 {
                self.io.acknowledge(ARBITRATION);
                return Err(Error::Arbitration);
            }
            if transmitting && status & ready != 0 && status & (1 << 14) != 0 {
                return Err(Error::NoAcknowledge);
            }
            if status & BUS_ERROR != 0 {
                self.io.acknowledge(BUS_ERROR);
                return Err(Error::Bus);
            }
            if status & ready != 0 {
                self.io.acknowledge(ready);
                return Ok(status);
            }
        }
        Err(Error::Timeout)
    }
    fn transfer(&mut self, address: u8, ops: &mut [Operation<'_>]) -> Result<(), Error> {
        if self.poisoned {
            return Err(Error::RecoveryRequired);
        }
        if address > 0x7f {
            return Err(Error::InvalidAddress);
        }
        if ops.is_empty() {
            return Ok(());
        }
        // The supplied C byte path does not establish address-only STOP behavior.
        // Fail before any bus access rather than inventing a zero-length probe.
        if ops.iter().any(|op| match op {
            Operation::Read(v) => v.is_empty(),
            Operation::Write(v) => v.is_empty(),
        }) {
            return Err(Error::EmptyOperation);
        }
        if address == 0 && self.control & (1 << 21) == 0 {
            return Err(Error::UnsupportedMode);
        }
        if self.attempts == 0 {
            return Err(Error::InvalidBudget);
        }
        let mut remaining = self.attempts - 1;
        if self.io.status() & BUSY != 0 {
            return Err(Error::Busy);
        }
        self.io
            .acknowledge(TX_EMPTY | RX_FULL | STOPPED | ARBITRATION | BUS_ERROR);
        let result = self.active_transfer(address, ops, &mut remaining);
        if result.is_err() {
            // Never force STOP after arbitration loss into another master's bus.
            // The partially active engine requires explicit board recovery; no
            // automatic replay, bus GPIO pulses or hidden reset is attempted.
            self.poisoned = true;
        }
        result
    }
    fn active_transfer(
        &mut self,
        address: u8,
        ops: &mut [Operation<'_>],
        remaining: &mut u32,
    ) -> Result<(), Error> {
        let mut previous = None;
        for index in 0..ops.len() {
            let reading = matches!(ops[index], Operation::Read(_));
            let last_op = index + 1 == ops.len();
            let next_read = !last_op && matches!(ops[index + 1], Operation::Read(_));
            if previous != Some(reading) {
                self.io.transmit((address << 1) | u8::from(reading));
                self.io.command(self.control | START | BYTE);
                self.wait(remaining, TX_EMPTY, true)?;
            }
            match &mut ops[index] {
                Operation::Write(bytes) => {
                    for (n, byte) in bytes.iter().enumerate() {
                        let final_byte = last_op && n + 1 == bytes.len();
                        self.io.transmit(*byte);
                        self.io
                            .command(self.control | BYTE | if final_byte { STOP } else { 0 });
                        self.wait(remaining, TX_EMPTY, true)?;
                    }
                }
                Operation::Read(bytes) => {
                    let len = bytes.len();
                    for (n, byte) in bytes.iter_mut().enumerate() {
                        let end_group = n + 1 == len && !next_read;
                        let final_byte = last_op && n + 1 == len;
                        self.io.command(
                            self.control
                                | BYTE
                                | if end_group { NAK } else { 0 }
                                | if final_byte { STOP } else { 0 },
                        );
                        self.wait(remaining, RX_FULL, false)?;
                        *byte = self.io.receive();
                    }
                }
            }
            previous = Some(reading);
        }
        self.wait(remaining, STOPPED, false)?;
        self.io.command(self.control);
        while *remaining != 0 {
            *remaining -= 1;
            if self.io.status() & BUSY == 0 {
                return Ok(());
            }
        }
        Err(Error::Timeout)
    }
}
pub struct I2c {
    master: Master<PacIo>,
    _local: PhantomData<*mut ()>,
}
impl I2c {
    /// Adopt an idle standard/fast-mode byte engine with confirmed inherited
    /// divider/timing. `attempts` is one transaction-wide register-read budget,
    /// not a fabricated wall-clock timeout. Empty operations are unsupported.
    ///
    /// # Safety
    /// Reserve controller/pins/IRQ against Linux, other images and ISRs; prove
    /// the actual mapped view and clocks/reset/pinmux. No live FIFO/DMA/slave
    /// transfer may exist. After an error, quiesce/recover the hardware before
    /// constructing another driver; dropping this object performs no recovery.
    pub unsafe fn inherited(regs: Registers, attempts: u32) -> Result<Self, Error> {
        if attempts == 0 {
            return Err(Error::InvalidBudget);
        }
        #[cfg(feature = "k1-rcpu")]
        let control = inherited_control(regs.icr().read().0)?;
        #[cfg(not(feature = "k1-rcpu"))]
        let control = inherited_control(regs.icr_read().read().0)?;
        Ok(Self {
            master: Master {
                io: PacIo(regs),
                control,
                attempts,
                poisoned: false,
            },
            _local: PhantomData,
        })
    }
}
impl embedded_hal::i2c::ErrorType for I2c {
    type Error = Error;
}
impl embedded_hal::i2c::I2c for I2c {
    fn transaction(&mut self, address: u8, operations: &mut [Operation<'_>]) -> Result<(), Error> {
        self.master.transfer(address, operations)
    }
}
#[path = "i2c_async.rs"]
mod asynchronous;
pub use asynchronous::{AsyncI2c, I2cIrq, IrqState};

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::VecDeque, vec, vec::Vec};
    #[derive(Default)]
    struct Model {
        status: VecDeque<u32>,
        tx: Vec<u8>,
        commands: Vec<u32>,
        acks: Vec<u32>,
        rx: VecDeque<u8>,
    }
    impl Io for Model {
        fn status(&mut self) -> u32 {
            self.status.pop_front().unwrap_or(0)
        }
        fn acknowledge(&mut self, bits: u32) {
            self.acks.push(bits);
        }
        fn command(&mut self, bits: u32) {
            self.commands.push(bits);
        }
        fn transmit(&mut self, byte: u8) {
            self.tx.push(byte);
        }
        fn receive(&mut self) -> u8 {
            self.rx.pop_front().unwrap()
        }
    }
    fn master(status: &[u32]) -> Master<Model> {
        Master {
            io: Model {
                status: status.iter().copied().collect(),
                ..Model::default()
            },
            control: inherited_control(3 << 13).unwrap(),
            attempts: 32,
            poisoned: false,
        }
    }
    #[test]
    fn adjacent_writes_merge_and_read_uses_repeated_start_final_nak_stop() {
        let mut engine = master(&[
            0, TX_EMPTY, TX_EMPTY, TX_EMPTY, TX_EMPTY, RX_FULL, RX_FULL, STOPPED, 0,
        ]);
        engine.io.rx = vec![0x12, 0x34].into();
        let mut read = [0; 2];
        engine
            .transfer(
                0x48,
                &mut [
                    Operation::Write(&[1]),
                    Operation::Write(&[2]),
                    Operation::Read(&mut read),
                ],
            )
            .unwrap();
        assert_eq!(read, [0x12, 0x34]);
        assert_eq!(engine.io.tx, [0x90, 1, 2, 0x91]);
        let commands: Vec<_> = engine.io.commands.iter().map(|v| v & 0xf).collect();
        assert_eq!(
            commands,
            [
                START | BYTE,
                BYTE,
                BYTE,
                START | BYTE,
                BYTE,
                BYTE | NAK | STOP,
                0
            ]
        );
        assert!(engine.io.acks.iter().all(|v| v & 0x3ffff == 0));
    }
    #[test]
    fn adjacent_reads_ack_until_the_final_group_byte() {
        let mut engine = master(&[0, TX_EMPTY, RX_FULL, RX_FULL, STOPPED, 0]);
        engine.io.rx = vec![3, 4].into();
        let (mut a, mut b) = ([0], [0]);
        engine
            .transfer(1, &mut [Operation::Read(&mut a), Operation::Read(&mut b)])
            .unwrap();
        assert_eq!((a, b), ([3], [4]));
        assert_eq!(engine.io.tx, [3]);
        assert_eq!(engine.io.commands[1] & NAK, 0);
        assert_eq!(engine.io.commands[2] & (NAK | STOP), NAK | STOP);
    }
    #[test]
    fn arbitration_and_timeout_do_not_force_stop_or_allow_replay() {
        for (status, expected) in [(ARBITRATION, Error::Arbitration), (0, Error::Timeout)] {
            let mut engine = master(&[0, status]);
            engine.attempts = 2;
            assert_eq!(
                engine.transfer(1, &mut [Operation::Write(&[1])]),
                Err(expected)
            );
            assert!(engine.io.commands.iter().all(|v| v & STOP == 0));
            let before = engine.io.commands.len();
            assert_eq!(
                engine.transfer(1, &mut [Operation::Write(&[1])]),
                Err(Error::RecoveryRequired)
            );
            assert_eq!(engine.io.commands.len(), before);
        }
    }
    #[test]
    fn invalid_requests_and_modes_fail_before_bus_commands() {
        let mut engine = master(&[]);
        assert_eq!(
            engine.transfer(128, &mut [Operation::Write(&[1])]),
            Err(Error::InvalidAddress)
        );
        assert_eq!(
            engine.transfer(1, &mut [Operation::Write(&[])]),
            Err(Error::EmptyOperation)
        );
        assert!(engine.io.commands.is_empty());
        assert_eq!(inherited_control(0), Err(Error::Disabled));
        assert_eq!(
            inherited_control((3 << 13) | (1 << 5)),
            Err(Error::UnsupportedMode)
        );
    }
    #[test]
    fn bypass_and_general_call_policy_preserved_before_any_bus_access() {
        let mut engine = master(&[0, TX_EMPTY, TX_EMPTY, STOPPED, 0]);
        engine.control = inherited_control((3 << 13) | (1 << 17) | (1 << 21)).unwrap();
        engine.transfer(0, &mut [Operation::Write(&[7])]).unwrap();
        assert!(
            engine
                .io
                .commands
                .iter()
                .all(|v| v & ((1 << 17) | (1 << 21)) == (1 << 17) | (1 << 21))
        );
        let mut engine = master(&[BUSY]);
        assert_eq!(engine.transfer(0, &mut []), Ok(()));
        assert_eq!(
            engine.transfer(0, &mut [Operation::Write(&[7])]),
            Err(Error::UnsupportedMode)
        );
        assert_eq!(engine.io.status.len(), 1); // Not even a status read.
        assert!(
            engine.io.commands.is_empty() && engine.io.tx.is_empty() && engine.io.acks.is_empty()
        );
        assert!(!engine.poisoned);
        let mut words = [0u32; 0x100 / 4];
        words[0] = (3 << 13) | (1 << 17);
        let regs = unsafe { Registers::from_ptr(words.as_mut_ptr().cast()) };
        let bus = unsafe { I2c::inherited(regs, 8) }.unwrap();
        assert_ne!(bus.master.control & (1 << 17), 0);
    }
}
