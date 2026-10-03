//! PXA PWM using board-confirmed inherited clocks. Gate/reset/pinmux ownership
//! stays explicit; programming is not promised glitch-free on a running output.
use core::marker::PhantomData;
#[cfg(feature = "k1-rcpu")]
use spacemit_pac::k1_system::RcpuPwm as Registers;
#[cfg(not(feature = "k1-rcpu"))]
use spacemit_pac::k3_system::Pwm as Registers;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidClock,
    InvalidPeriod,
    InvalidDuty,
    FullDutyUnavailable,
    NotConfigured,
}
impl embedded_hal::pwm::Error for Error {
    fn kind(&self) -> embedded_hal::pwm::ErrorKind {
        embedded_hal::pwm::ErrorKind::Other
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub prescale: u8,
    pub period: u16,
    pub duty: u16,
}
/// Source equation: period=(prescale+1)*(PV+1)/input_hz. Quantizes downward,
/// rejects unrepresentable periods instead of overflowing or inventing a rate.
pub fn settings(
    input_hz: u32,
    period_ns: u64,
    duty_ns: u64,
    full_duty: bool,
) -> Result<Settings, Error> {
    if input_hz == 0 {
        return Err(Error::InvalidClock);
    }
    if period_ns == 0 {
        return Err(Error::InvalidPeriod);
    }
    if duty_ns > period_ns {
        return Err(Error::InvalidDuty);
    }
    let cycles = u128::from(input_hz) * u128::from(period_ns) / 1_000_000_000;
    if !(1..=65536).contains(&cycles) {
        return Err(Error::InvalidPeriod);
    }
    let prescale = (cycles - 1) / 1024;
    let count = cycles / (prescale + 1);
    let duty = count * u128::from(duty_ns) / u128::from(period_ns);
    let duty = if duty_ns == period_ns && full_duty {
        1 << 10
    } else if duty > 1023 {
        return Err(Error::FullDutyUnavailable);
    } else {
        duty as u16
    };
    Ok(Settings {
        prescale: prescale as u8,
        period: (count - 1) as u16,
        duty,
    })
}
pub struct Pwm {
    regs: Registers,
    input_hz: u32,
    full_duty: bool,
    settings: Option<Settings>,
    _local: PhantomData<*mut ()>,
}
impl Pwm {
    /// No MMIO or inferred clocks at construction.
    ///
    /// # Safety
    /// Reserve this channel/pin and its confirmed device mapping against Linux,
    /// other cores and ISRs. Board must supply the actual inherited input rate,
    /// deassert reset and establish pinmux. `full_duty` must describe actual FD
    /// support, not a guessed DT property. Quiesce circuits before reconfiguring.
    pub unsafe fn new(regs: Registers, input_hz: u32, full_duty: bool) -> Result<Self, Error> {
        if input_hz == 0 {
            return Err(Error::InvalidClock);
        }
        Ok(Self {
            regs,
            input_hz,
            full_duty,
            settings: None,
            _local: PhantomData,
        })
    }
    pub fn configure(&mut self, period_ns: u64, duty_ns: u64) -> Result<Settings, Error> {
        let config = settings(self.input_hz, period_ns, duty_ns, self.full_duty)?;
        critical_section::with(|_| {
            // Preserve shutdown/counter policy inherited from the board. Neither
            // field is an output-enable substitute for the actual clock gate.
            self.regs
                .pwm_crx()
                .modify(|v| v.set_prescale(config.prescale));
            self.regs.pwm_dcr().write(|v| v.0 = u32::from(config.duty));
            self.regs
                .pwm_pcr()
                .write(|v| v.0 = u32::from(config.period));
        });
        self.settings = Some(config);
        Ok(config)
    }
}
impl embedded_hal::pwm::ErrorType for Pwm {
    type Error = Error;
}
impl embedded_hal::pwm::SetDutyCycle for Pwm {
    fn max_duty_cycle(&self) -> u16 {
        self.settings.map_or(0, |s| s.period + 1)
    }
    fn set_duty_cycle(&mut self, duty: u16) -> Result<(), Error> {
        let config = self.settings.as_mut().ok_or(Error::NotConfigured)?;
        let max = config.period + 1;
        if duty > max {
            return Err(Error::InvalidDuty);
        }
        let value = if duty == max && self.full_duty {
            1 << 10
        } else if duty > 1023 {
            return Err(Error::FullDutyUnavailable);
        } else {
            duty
        };
        self.regs.pwm_dcr().write(|v| v.0 = u32::from(value));
        config.duty = value;
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use embedded_hal::pwm::SetDutyCycle;
    #[test]
    fn arithmetic_limits_and_large_inputs_are_checked() {
        assert_eq!(
            settings(1_000_000, 1_000_000, 500_000, true),
            Ok(Settings {
                prescale: 0,
                period: 999,
                duty: 500
            })
        );
        assert_eq!(
            settings(1_000_000, 65_536_000, 0, true),
            Ok(Settings {
                prescale: 63,
                period: 1023,
                duty: 0
            })
        );
        assert_eq!(settings(1, 1, 0, true), Err(Error::InvalidPeriod));
        assert_eq!(
            settings(u32::MAX, u64::MAX, 0, true),
            Err(Error::InvalidPeriod)
        );
        assert_eq!(settings(0, 1, 0, true), Err(Error::InvalidClock));
        assert_eq!(settings(1, 0, 0, true), Err(Error::InvalidPeriod));
        assert_eq!(settings(1, 1, 2, true), Err(Error::InvalidDuty));
    }
    #[test]
    fn full_duty_capability_does_not_silently_change_period() {
        assert_eq!(
            settings(1_000_000, 1_024_000, 1_024_000, false),
            Err(Error::FullDutyUnavailable)
        );
        assert_eq!(
            settings(1_000_000, 1_024_000, 1_024_000, true)
                .unwrap()
                .duty,
            1024
        );
    }
    #[test]
    fn typed_words_preserve_control_policy_and_trait_bounds() {
        let mut words = [0u32; 8];
        words[0] = 0x140;
        let mut pwm = unsafe {
            Pwm::new(
                Registers::from_ptr(words.as_mut_ptr().cast()),
                1_000_000,
                true,
            )
        }
        .unwrap();
        assert_eq!(pwm.set_duty_cycle(1), Err(Error::NotConfigured));
        pwm.configure(1_000_000, 500_000).unwrap();
        assert_eq!(words[..3], [0x140, 500, 999]);
        assert_eq!(pwm.max_duty_cycle(), 1000);
        pwm.set_duty_cycle_fully_on().unwrap();
        assert_eq!(words[1], 1024);
        let before = words;
        assert_eq!(pwm.set_duty_cycle(1001), Err(Error::InvalidDuty));
        assert_eq!(words, before);
    }
}
