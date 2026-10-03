//! K3 SDK-backed MFPR settings. Never reuse K1's split drive encoding.
//! Schmitt/drive overlap and QSPI label conflicts are deliberately not hidden.
use core::marker::PhantomData;
use spacemit_pac::{
    common::{RW, Reg},
    k3_pinmux::regs::Pin,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pull {
    None,
    Up,
    Down,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    pub function: u8,
    pub pull: Pull,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidEncoding,
    NotWakeCapable,
}
pub struct PinmuxPin {
    reg: Reg<Pin, RW>,
    wake_capable: bool,
    _local: PhantomData<*mut ()>,
}
impl PinmuxPin {
    /// Reserve exactly one generated MFPR word. No bank-wide default setup.
    ///
    /// # Safety
    /// Prove this word's actual device mapping, pin applicability, exclusive
    /// ownership against Linux/ISRs/other images, quiescence and permitted mux,
    /// voltage/pull settings. The SDK's0x250 DT aperture does not cover every
    /// published word. `pad_145`/`pad_146` have unresolved QSPI signal labels.
    /// `wake_capable` must come from reviewed board/pin evidence, not a default.
    pub unsafe fn new(reg: Reg<Pin, RW>, wake_capable: bool) -> Self {
        Self {
            reg,
            wake_capable,
            _local: PhantomData,
        }
    }
    /// Change only mux and pull encoding; preserve edge, drive and reserved bits.
    pub fn configure(&mut self, config: Config) -> Result<(), Error> {
        if config.function > 7 {
            return Err(Error::InvalidEncoding);
        }
        self.reg.modify(|v| {
            v.set_function(config.function);
            v.set_pull(match config.pull {
                Pull::None => 0,
                Pull::Up => 6,
                Pull::Down => 5,
            });
        });
        Ok(())
    }
    /// Write the SDK's raw PAD_DS encoding, not a claimed current in mA.
    ///
    /// # Safety
    /// K3 SDK ST[9:8] overlaps PAD_DS[12:9]. Changing drive can also change the
    /// apparent Schmitt bit9. Board must explicitly approve the resulting shared
    /// bit encoding/electrical behavior. No independent Schmitt setter exists.
    pub unsafe fn set_drive_encoding(&mut self, encoding: u8) -> Result<(), Error> {
        if encoding > 15 {
            return Err(Error::InvalidEncoding);
        }
        self.reg.modify(|v| v.set_drive(encoding));
        Ok(())
    }
    /// SDK EDGE_NONE disables detection. This is not a pending-status ACK.
    pub fn wake_edges(&mut self, edges: crate::gpio::Edges) -> Result<(), Error> {
        if !self.wake_capable {
            return Err(Error::NotWakeCapable);
        }
        self.reg.modify(|v| {
            v.set_edge_none(edges == crate::gpio::Edges::Disabled);
            v.set_edge_rise(matches!(
                edges,
                crate::gpio::Edges::Rising | crate::gpio::Edges::Both
            ));
            v.set_edge_fall(matches!(
                edges,
                crate::gpio::Edges::Falling | crate::gpio::Edges::Both
            ));
        });
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn k3_mux_pull_preserve_ambiguous_electrical_and_wake_bits() {
        let mut words = [0u32; 0x26c / 4];
        let bank = unsafe { spacemit_pac::k3_pinmux::Mfpr::from_ptr(words.as_mut_ptr().cast()) };
        words[0] = 0xa5a5_1ff8;
        let mut pin = unsafe { PinmuxPin::new(bank.gpio_00(), false) };
        pin.configure(Config {
            function: 4,
            pull: Pull::Up,
        })
        .unwrap();
        assert_eq!(words[0], (0xa5a5_1ff8 & !0xe007) | 0xc004);
        let before = words[0];
        assert_eq!(
            pin.configure(Config {
                function: 8,
                pull: Pull::Down
            }),
            Err(Error::InvalidEncoding)
        );
        assert_eq!(
            unsafe { pin.set_drive_encoding(16) },
            Err(Error::InvalidEncoding)
        );
        assert_eq!(
            pin.wake_edges(crate::gpio::Edges::Both),
            Err(Error::NotWakeCapable)
        );
        assert_eq!(words[0], before);
        unsafe { pin.set_drive_encoding(8) }.unwrap();
        assert_eq!(words[0], (before & !0x1e00) | 0x1000);
    }
    #[test]
    fn k3_sparse_last_word_and_conditional_edges() {
        let mut words = [0u32; 0x26c / 4];
        let bank = unsafe { spacemit_pac::k3_pinmux::Mfpr::from_ptr(words.as_mut_ptr().cast()) };
        let mut pin = unsafe { PinmuxPin::new(bank.pwr_ssp_rxd(), true) };
        pin.wake_edges(crate::gpio::Edges::Both).unwrap();
        assert_eq!(words[0x268 / 4], 0x30);
        pin.wake_edges(crate::gpio::Edges::Disabled).unwrap();
        assert_eq!(words[0x268 / 4], 0x40);
        assert_eq!(words[0x20c / 4], 0);
        assert_eq!(words[0x210 / 4], 0);
    }
}
