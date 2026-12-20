//! The probe-hs pin map and the board's safe states.
//!
//! Pin numbers are the CH32V305GBU6's QFN-28 pins, checked against WCH's CH32V303/305/
//! 307/317 datasheet V3.9, table 3-1, and against the netlist in
//! `hardware/probe-hs/Board layout.wpcb`. Two package pins carry two ports each, bonded
//! inside the package: pin 7 is PA4 and PA1, and pin 18 is PA8 and PC9 (datasheet note 6).
//! Neither pair may have both ports driving.
//!
//! The target side is behind six 74LVC1T45 translators. Their `DIR` inputs decide who
//! drives each line:
//!
//! | Translator | Line | `DIR` | high means |
//! |---|---|---|---|
//! | U4 | SWCLK/TCK | `TGT_OE` (PB10) | probe drives the target |
//! | U5 | SWDIO/TMS | `DIO_DIR` (PB11) | probe drives the target |
//! | U6 | TDI (and VCOM TX) | `TGT_OE` (PB10) | probe drives the target |
//! | U7 | TDO/SWO | tied low | always target to probe |
//! | U8 | VCOM RX | tied low | always target to probe |
//! | U9 | nTRST | `TGT_OE` (PB10) | probe drives the target |
//!
//! When `DIR` is low the translator drives the MCU side from the target side, so every
//! MCU pin on such a line must be an input then.

use crate::gpio::{Mode, Pin, Port, config_word};

/// PA5, SPI1 SCK: the SWD clock, onto U4. Shares `SWCLK_A` with [`TCK`] through R5 (220 Ohm).
pub const SWCLK: Pin = Pin::new(Port::A, 5);
/// PA6, SPI1 MISO: reads `SWDIO_A`, the MCU side of U5.
pub const SWDIO_IN: Pin = Pin::new(Port::A, 6);
/// PA7, SPI1 MOSI: drives `SWDIO_A` through R4 (470 Ohm). JTAG TMS as a GPIO.
pub const SWDIO_OUT: Pin = Pin::new(Port::A, 7);
/// PA4, ADC channel 4: VTREF through a 100k/100k divider. Bonded to PA1 (ADC channel 1).
pub const VTREF_SENSE: Pin = Pin::new(Port::A, 4);
/// PA1, the other port on package pin 7. Kept analog like PA4.
pub const VTREF_SENSE_ALT: Pin = Pin::new(Port::A, 1);
/// PA8, USART1 RX with remap 2 (NRZ SWO), TIM1 CH1. Bonded to PC9 (TIM8 CH4).
pub const SWO: Pin = Pin::new(Port::A, 8);
/// PC9, the other port on package pin 18. Never an output.
pub const SWO_ALT: Pin = Pin::new(Port::C, 9);

/// PB10: high lets U4, U6 and U9 drive SWCLK, TDI and nTRST on the target.
pub const TGT_OE: Pin = Pin::new(Port::B, 10);
/// PB11: high lets U5 drive SWDIO/TMS on the target.
pub const DIO_DIR: Pin = Pin::new(Port::B, 11);
/// PB12: high switches 3.3 V onto VTREF and lights the green LED. Also SPI2 NSS and TIM1
/// BKIN by default, so SPI2 must use software NSS and TIM1 must keep its break input off.
pub const TPWR_EN: Pin = Pin::new(Port::B, 12);
/// PB13, SPI2 SCK: the JTAG clock, onto `SWCLK_A` through R5.
pub const TCK: Pin = Pin::new(Port::B, 13);
/// PB14, SPI2 MISO: JTAG TDO (the same net as [`SWO`]).
pub const TDO: Pin = Pin::new(Port::B, 14);
/// PB15, SPI2 MOSI: JTAG TDI, onto U6. Also USART1 TX under remap 2, so USART1's
/// transmitter stays off.
pub const TDI: Pin = Pin::new(Port::B, 15);

/// PC2, ADC channel 12: the target's nRESET through a 1M/1M divider with a 10 nF filter.
pub const NRST_SENSE: Pin = Pin::new(Port::C, 2);
/// PC3: the BOOT button to GND, read with the internal pull-up.
pub const BOOT_BUTTON: Pin = Pin::new(Port::C, 3);
/// PC8: high turns Q4 on, which pulls the target's nRESET low.
pub const NRST_DRIVE: Pin = Pin::new(Port::C, 8);
/// PC10, UART4 TX: VCOM transmit, onto `TDI_A` through R6 (220 Ohm).
pub const VCOM_TX: Pin = Pin::new(Port::C, 10);
/// PC11, UART4 RX: VCOM receive, from U8 (pin 17 of the 20-pin header).
pub const VCOM_RX: Pin = Pin::new(Port::C, 11);
/// PC12: the blue status LED (D1), high is on. The bootloader keeps it on while it waits
/// in DFU mode; the application lights it while a debugger holds a session (the
/// "connected" LED of CMSIS-DAP's `DAP_HostStatus`).
pub const LED: Pin = Pin::new(Port::C, 12);
/// PD2: nTRST through U9; low holds the target's TAP in reset.
pub const NTRST: Pin = Pin::new(Port::D, 2);

/// `CFGLR` of port A while no debug session is running: SWCLK, SWDIO in and SWDIO out are
/// pulled inputs (U4 and U5 drive them from the target side), the ADC pins and the pins
/// the QFN-28 doesn't bond out are analog.
pub const PORTA_LOW_IDLE: u32 = config_word([
    Mode::Analog,   // PA0, not bonded
    Mode::Analog,   // PA1, VTREF sense (bonded to PA4)
    Mode::Analog,   // PA2, not bonded
    Mode::Analog,   // PA3, not bonded
    Mode::Analog,   // PA4, VTREF sense
    Mode::PullDown, // PA5, SWCLK_A
    Mode::PullUp,   // PA6, SWDIO_A
    Mode::PullUp,   // PA7, SWDIO_MOSI (into SWDIO_A through R4)
]);

/// `CFGLR` of port A while SPI1 clocks SWD: SCK and MOSI on SPI1, MISO an input.
pub const PORTA_LOW_SWD_SPI: u32 = config_word([
    Mode::Analog,
    Mode::Analog,
    Mode::Analog,
    Mode::Analog,
    Mode::Analog,
    Mode::Alternate, // PA5, SPI1 SCK
    Mode::Floating,  // PA6, SPI1 MISO
    Mode::Alternate, // PA7, SPI1 MOSI
]);

/// `CFGLR` of port A while SWD bits are bit-banged: SCK and MOSI as GPIO outputs.
pub const PORTA_LOW_SWD_GPIO: u32 = config_word([
    Mode::Analog,
    Mode::Analog,
    Mode::Analog,
    Mode::Analog,
    Mode::Analog,
    Mode::Output,   // PA5, SWCLK
    Mode::Floating, // PA6, SWDIO in
    Mode::Output,   // PA7, SWDIO out
]);

/// `CFGLR` of port A in JTAG mode: PA5 must be an input because PB13 drives `SWCLK_A`
/// through R5; PA7 drives TMS as a GPIO.
pub const PORTA_LOW_JTAG: u32 = config_word([
    Mode::Analog,
    Mode::Analog,
    Mode::Analog,
    Mode::Analog,
    Mode::Analog,
    Mode::Floating, // PA5, driven by PB13 through R5
    Mode::Floating, // PA6, unused in JTAG
    Mode::Output,   // PA7, TMS
]);

/// `CFGHR` of port B outside JTAG: the three control outputs, TCK and TDI as inputs (U4
/// and U6 may be driving them), TDO pulled up so a missing target reads as idle.
pub const PORTB_HIGH_IDLE: u32 = config_word([
    Mode::Analog,   // PB8, not bonded
    Mode::Analog,   // PB9, not bonded
    Mode::Output,   // PB10, TGT_OE
    Mode::Output,   // PB11, DIO_DIR
    Mode::Output,   // PB12, TPWR_EN
    Mode::Floating, // PB13, TCK_SPI2
    Mode::PullUp,   // PB14, TDO_A
    Mode::Floating, // PB15, TDI_A
]);

/// `CFGHR` of port B while SPI2 clocks JTAG.
pub const PORTB_HIGH_JTAG_SPI: u32 = config_word([
    Mode::Analog,
    Mode::Analog,
    Mode::Output,
    Mode::Output,
    Mode::Output,
    Mode::Alternate, // PB13, SPI2 SCK
    Mode::PullUp,    // PB14, SPI2 MISO
    Mode::Alternate, // PB15, SPI2 MOSI
]);

/// `CFGHR` of port B while JTAG bits are bit-banged.
pub const PORTB_HIGH_JTAG_GPIO: u32 = config_word([
    Mode::Analog,
    Mode::Analog,
    Mode::Output,
    Mode::Output,
    Mode::Output,
    Mode::Output, // PB13, TCK
    Mode::PullUp, // PB14, TDO
    Mode::Output, // PB15, TDI
]);

/// Puts every pin in its power-on safe state: the probe drives nothing on the target side,
/// target power is off and the target's reset is released.
///
/// This matches what the board's pull resistors (R7, R8, R21, R22) hold while the MCU is
/// in reset, so calling it at any time is glitch-free.
pub fn init_safe_state() {
    use ch32_hal::pac;
    use pac::gpio::regs::{Cfghr, Cfglr};

    // Control outputs low before they become outputs.
    TGT_OE.set_low();
    DIO_DIR.set_low();
    TPWR_EN.set_low();
    NRST_DRIVE.set_low();
    LED.set_low();

    // Pull directions for the target-side inputs (OUTDR selects up or down).
    SWCLK.set_low();
    SWDIO_IN.set_high();
    SWDIO_OUT.set_high();
    TDO.set_high();

    pac::GPIOA.cfglr().write_value(Cfglr(PORTA_LOW_IDLE));
    pac::GPIOB.cfghr().write_value(Cfghr(PORTB_HIGH_IDLE));

    SWO.set_mode(Mode::PullUp);
    SWO_ALT.set_mode(Mode::Floating);
    NRST_SENSE.set_mode(Mode::Analog);
    BOOT_BUTTON.set_mode(Mode::PullUp);
    NRST_DRIVE.set_mode(Mode::Output);
    VCOM_TX.set_mode(Mode::PullUp);
    VCOM_RX.set_mode(Mode::PullUp);
    LED.set_mode(Mode::Output);
    NTRST.set_mode(Mode::PullUp);
}

/// Drives the target-side lines for a debug session, following the order the hardware
/// needs: idle levels first, then the translators' direction, then the MCU outputs.
///
/// SWD and JTAG then configure their own pins (see `swd` and `jtag`).
pub fn enable_target_drive() {
    // nTRST released, SWCLK idle high, TDI idle high; still inputs with pulls here.
    NTRST.set_mode(Mode::PullUp);
    SWCLK.set_high();
    TGT_OE.set_high();
    NTRST.set_mode(Mode::Output);
    NTRST.set_high();
}

/// Stops driving the target: the reverse of [`enable_target_drive`], ending in the safe
/// state's pin configuration (target power and reset are left as they are).
pub fn disable_target_drive() {
    use ch32_hal::pac;
    use pac::gpio::regs::{Cfghr, Cfglr};

    // MCU pins back to inputs first, so nothing fights U4/U5/U6/U9 when they turn round.
    SWCLK.set_low();
    SWDIO_IN.set_high();
    SWDIO_OUT.set_high();
    pac::GPIOA.cfglr().write_value(Cfglr(PORTA_LOW_IDLE));
    pac::GPIOB.cfghr().write_value(Cfghr(PORTB_HIGH_IDLE));
    NTRST.set_mode(Mode::PullUp);
    // VCOM TX shares TDI_A, which U6 drives once TGT_OE is low.
    VCOM_TX.set_mode(Mode::PullUp);
    DIO_DIR.set_low();
    TGT_OE.set_low();
}

/// Whether the BOOT button is held (it pulls PC3 to GND). The bootloader reads it at
/// start-up; the application doesn't.
#[allow(dead_code)]
pub fn boot_button_held() -> bool {
    !BOOT_BUTTON.is_high()
}
