//! Voltage sensing and target power.
//!
//! ADC1 measures three things, all through dividers on the board:
//!
//! | Signal | Pin | Channel | Divider |
//! |---|---|---|---|
//! | VTREF | PA4 (and PA1, bonded to the same package pin) | 4 | 100k/100k, 100 nF |
//! | target nRESET | PC2 | 12 | 1M/1M, 10 nF |
//! | internal reference (about 1.2 V) | - | 17 | none |
//!
//! The internal reference gives the ADC's supply (VDDA, nominally 3.3 V), so readings don't
//! depend on the regulator's accuracy.
//!
//! The ADC clock may not exceed 14 MHz (datasheet table 4-42). Its prescaler divides PCLK2
//! by at most 8, which is why PCLK2 runs at 72 MHz rather than 144 (72 / 6 = 12 MHz).
//!
//! The nRESET divider's filter has a 5 ms time constant, so it shows the reset line's
//! level but not short pulses.
//!
//! # Target power
//!
//! `TPWR_EN` (PB12) switches the probe's 3.3 V onto VTREF through Q1/Q2. The firmware only
//! turns it on when VTREF reads below [`VTREF_ABSENT_MV`] (no other supply on the target's
//! rail), and turns it off again if VTREF doesn't settle near 3.3 V, which would mean a
//! short or a heavy load. The board's interlock (Q5) blocks the switch in hardware when
//! VTREF is already powered; the firmware check is the first line.

use ch32_hal::pac;
use embassy_time::{Duration, Timer, block_for};

use crate::board::{TPWR_EN, VTREF_SENSE, VTREF_SENSE_ALT};
use crate::gpio::Mode;

/// VTREF below this counts as "nothing powering the target".
pub const VTREF_ABSENT_MV: u16 = 300;
/// After switching power on, VTREF must reach this within [`POWER_SETTLE`].
pub const VTREF_POWERED_MIN_MV: u16 = 3_000;
/// With power on, VTREF above this means the interlock (Q5) has cut the FETs because the
/// target drives its own, higher, supply.
pub const VTREF_INTERLOCK_MV: u16 = 3_500;
/// Time allowed for the target's rail to come up.
pub const POWER_SETTLE: Duration = Duration::from_millis(20);

const CH_VTREF: u8 = 4;
const CH_NRESET: u8 = 12;
const CH_VREFINT: u8 = 17;
/// The internal reference's typical voltage.
const VREFINT_MV: u32 = 1_200;

/// Why target power was refused or dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerError {
    /// Something else already powers VTREF.
    AlreadyPowered,
    /// VTREF didn't come up after switching on: likely a short or overload.
    NoRise,
}

/// Starts ADC1: clock, power-up and calibration.
pub fn init() {
    // Both ports on package pin 7 stay analog: either one driving would fight the divider.
    VTREF_SENSE.set_mode(Mode::Analog);
    VTREF_SENSE_ALT.set_mode(Mode::Analog);
    let rcc = pac::RCC;
    rcc.cfgr0()
        .modify(|w| w.set_adcpre(pac::rcc::vals::Adcpre::DIV6));
    rcc.apb2pcenr().modify(|w| w.set_adc1en(true));

    let adc = pac::ADC1;
    adc.ctlr2().modify(|w| {
        w.set_adon(true);
        // The internal reference needs this to be readable.
        w.set_tsvrefe(true);
        // Software start of regular conversions.
        w.set_exttrig(true);
        w.set_extsel(pac::adc::vals::Extsel::from_bits(7));
    });
    // Long sampling for every channel used: the sources are 50k to 500k behind a capacitor.
    use pac::adc::vals::SampleTime;
    adc.samptr2()
        .modify(|w| w.set_smp(usize::from(CH_VTREF), SampleTime::CYCLES239_5));
    adc.samptr1().modify(|w| {
        w.set_smp(usize::from(CH_NRESET - 10), SampleTime::CYCLES239_5);
        w.set_smp(usize::from(CH_VREFINT - 10), SampleTime::CYCLES239_5);
    });
    // Power-up time, then calibration.
    for _ in 0..1_000 {
        core::hint::spin_loop();
    }
    adc.ctlr2().modify(|w| w.set_rstcal(true));
    while adc.ctlr2().read().rstcal() {}
    adc.ctlr2().modify(|w| w.set_cal(true));
    while adc.ctlr2().read().cal() {}
}

/// One conversion of `channel`, raw 12-bit.
fn convert(channel: u8) -> u16 {
    let adc = pac::ADC1;
    adc.rsqr1().modify(|w| w.set_l(0));
    adc.rsqr3().modify(|w| w.set_sq(0, channel));
    adc.statr().modify(|w| w.set_eoc(false));
    adc.ctlr2().modify(|w| w.set_swstart(true));
    while !adc.statr().read().eoc() {}
    adc.rdatar().read().data()
}

/// The ADC supply in millivolts, from the internal reference.
pub fn vdda_mv() -> u32 {
    let raw = u32::from(convert(CH_VREFINT)).max(1);
    VREFINT_MV * 4095 / raw
}

fn divided_mv(channel: u8) -> u16 {
    let vdda = vdda_mv();
    let raw = u32::from(convert(channel));
    // Both dividers halve the voltage.
    (raw * vdda * 2 / 4095).min(u32::from(u16::MAX)) as u16
}

/// The target's reference voltage in millivolts.
pub fn vtref_mv() -> u16 {
    divided_mv(CH_VTREF)
}

/// The target's nRESET line in millivolts (filtered; see the module documentation).
pub fn nreset_mv() -> u16 {
    divided_mv(CH_NRESET)
}

/// Whether the probe is powering the target.
pub fn target_power_on() -> bool {
    pac::GPIOB.outdr().read().0 & TPWR_EN.mask() != 0
}

/// Switches target power. Turning it on is refused when VTREF is already powered, and
/// undone if VTREF doesn't come up.
///
/// Waits for the rail to settle without yielding, which stalls the other tasks for
/// [`POWER_SETTLE`]; acceptable for a command the host sends once per session.
pub fn set_target_power_blocking(on: bool) -> Result<(), PowerError> {
    if !on {
        TPWR_EN.set_low();
        return Ok(());
    }
    if target_power_on() {
        return Ok(());
    }
    if vtref_mv() > VTREF_ABSENT_MV {
        return Err(PowerError::AlreadyPowered);
    }
    TPWR_EN.set_high();
    block_for(POWER_SETTLE);
    if vtref_mv() < VTREF_POWERED_MIN_MV {
        TPWR_EN.set_low();
        return Err(PowerError::NoRise);
    }
    Ok(())
}

/// Watches VTREF while the probe powers the target and switches off on a sag (a short
/// after power-up) or a rise (the interlock tripped; dropping `TPWR_EN` also puts out the
/// green LED, which follows it). Runs forever.
pub async fn monitor() -> ! {
    loop {
        Timer::after(Duration::from_millis(10)).await;
        if target_power_on() {
            let mv = vtref_mv();
            if !(VTREF_POWERED_MIN_MV..=VTREF_INTERLOCK_MV).contains(&mv) {
                TPWR_EN.set_low();
            }
        }
    }
}
