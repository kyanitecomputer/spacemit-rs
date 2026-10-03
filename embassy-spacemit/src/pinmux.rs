//! K1 MFPR programming through a selected, generated sparse pin accessor.
//! K3 has no reviewed MFPR layout in this PAC: do not reuse the K1 encoding.
use core::marker::PhantomData;
use spacemit_pac::{
    common::{RW, Reg},
    k1_pinmux::regs::Pin,
};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pull {
    AlternateFunction,
    None,
    Up,
    Down,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    pub function: u8,
    /// Raw DS[2:0] encoding, not a fabricated drive-current value.
    pub drive: u8,
    pub schmitt: u8,
    pub pull: Pull,
    pub slew_control: bool,
    /// Applicable only to pads whose board contract permits strong pulls.
    pub strong_pull: bool,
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
    /// Reserve one source-named MFPR word, e.g. `mfpr.gpio_127()`.
    /// No contiguous pin-address formula or uniform reset is assumed.
    ///
    /// # Safety
    /// The word and its physical pin must be exclusively owned, mapped as device
    /// memory and quiescent. Board must establish permitted alternate functions,
    /// voltage/drive/pull settings and actual wake applicability for this pin.
    /// No concurrent ISR/Linux/other-core accessor may change this word.
    pub unsafe fn new(reg: Reg<Pin, RW>, wake_capable: bool) -> Self {
        Self {
            reg,
            wake_capable,
            _local: PhantomData,
        }
    }
    pub fn configure(&mut self, config: Config) -> Result<(), Error> {
        if config.function > 7 || config.drive > 7 || config.schmitt > 3 {
            return Err(Error::InvalidEncoding);
        }
        self.reg.modify(|v| {
            v.set_af_sel(config.function);
            v.set_drive_1_0(config.drive & 3);
            v.set_drive_2(config.drive & 4 != 0);
            v.set_st_1_0(config.schmitt);
            v.set_sle(config.slew_control);
            v.set_spu(config.strong_pull);
            v.set_pull_sel(config.pull != Pull::AlternateFunction);
            v.set_pullup_en(config.pull == Pull::Up);
            v.set_pulldn_en(config.pull == Pull::Down);
        });
        Ok(())
    }
    /// Conditional wake-edge fields are untouched unless the board proved them.
    /// EDGE_CLEAR disables detection; it is not treated as a W1C status bit.
    pub fn wake_edges(&mut self, edges: crate::gpio::Edges) -> Result<(), Error> {
        if !self.wake_capable {
            return Err(Error::NotWakeCapable);
        }
        self.reg.modify(|v| {
            v.set_edge_clear(edges == crate::gpio::Edges::Disabled);
            v.set_edge_rise_en(matches!(
                edges,
                crate::gpio::Edges::Rising | crate::gpio::Edges::Both
            ));
            v.set_edge_fall_en(matches!(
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
    fn split_drive_preserves_reserved_and_unrequested_wake_fields() {
        let mut words = [0u32; 0x250 / 4];
        let regs = unsafe { spacemit_pac::k1_pinmux::Mfpr::from_ptr(words.as_mut_ptr().cast()) };
        words[0x24c / 4] = 0xa5a5_0070;
        let mut pin = unsafe { PinmuxPin::new(regs.gpio_127(), false) };
        let mut config = Config {
            function: 3,
            drive: 6,
            schmitt: 1,
            pull: Pull::Up,
            slew_control: true,
            strong_pull: false,
        };
        pin.configure(config).unwrap();
        assert_eq!(words[0x24c / 4], 0xa5a5_d5f3);
        assert_eq!(
            pin.wake_edges(crate::gpio::Edges::Both),
            Err(Error::NotWakeCapable)
        );
        let before = words;
        config.drive = 8;
        assert_eq!(pin.configure(config), Err(Error::InvalidEncoding));
        assert_eq!(words, before);
    }
    #[test]
    fn wake_detection_disable_is_explicit_not_acknowledgement() {
        let mut words = [0u32; 0x250 / 4];
        let regs = unsafe { spacemit_pac::k1_pinmux::Mfpr::from_ptr(words.as_mut_ptr().cast()) };
        let mut pin = unsafe { PinmuxPin::new(regs.gpio_00(), true) };
        pin.wake_edges(crate::gpio::Edges::Both).unwrap();
        assert_eq!(words[1], 0x30);
        pin.wake_edges(crate::gpio::Edges::Disabled).unwrap();
        assert_eq!(words[1], 0x40);
    }
}
