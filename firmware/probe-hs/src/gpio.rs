//! Register-level GPIO access.
//!
//! The debug engines switch pins between GPIO and peripheral functions in the middle of a
//! transaction, so they talk to the GPIO registers directly instead of going through the
//! HAL's pin types. Everything here is a single volatile access per call.
//!
//! On the CH32V30x each pin has a 4-bit field in `CFGLR` (pins 0 to 7) or `CFGHR` (pins 8
//! to 15): `MODE[1:0]` (00 input, 11 output at 50 MHz) and `CNF[1:0]`. For inputs `CNF` is
//! 00 analog, 01 floating, 10 pulled (the `OUTDR` bit picks up or down); for outputs it is
//! 00 push-pull, 01 open-drain, 10 alternate-function push-pull, 11 alternate-function
//! open-drain.

use ch32_hal::pac;
use pac::gpio::regs::{Bcr, Bshr, Cfghr, Cfglr};

/// A GPIO port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Port {
    /// Port A.
    A,
    /// Port B.
    B,
    /// Port C.
    C,
    /// Port D.
    D,
}

impl Port {
    /// The port's register block.
    #[inline(always)]
    pub fn regs(self) -> pac::gpio::Gpio {
        match self {
            Port::A => pac::GPIOA,
            Port::B => pac::GPIOB,
            Port::C => pac::GPIOC,
            Port::D => pac::GPIOD,
        }
    }
}

/// How a pin is configured.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Analog input: digital input buffer off (ADC pins, unbonded pins).
    Analog,
    /// Digital input with no pull.
    Floating,
    /// Digital input with the internal pull-up (about 40 kOhm).
    PullUp,
    /// Digital input with the internal pull-down (about 40 kOhm).
    PullDown,
    /// Push-pull output, 50 MHz edge rate.
    Output,
    /// Alternate-function push-pull output, 50 MHz edge rate.
    Alternate,
}

impl Mode {
    /// The 4-bit `CNF:MODE` field for this mode.
    pub const fn nibble(self) -> u32 {
        match self {
            Mode::Analog => 0x0,
            Mode::Floating => 0x4,
            Mode::PullUp | Mode::PullDown => 0x8,
            Mode::Output => 0x3,
            Mode::Alternate => 0xB,
        }
    }
}

/// One pin of one port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pin {
    /// The port.
    pub port: Port,
    /// The pin number within the port, 0 to 15.
    pub n: u8,
}

impl Pin {
    /// Names a pin.
    pub const fn new(port: Port, n: u8) -> Self {
        Self { port, n }
    }

    /// The pin's bit in `OUTDR`, `INDR`, `BSHR` and `BCR`.
    #[inline(always)]
    pub const fn mask(self) -> u32 {
        1 << self.n
    }

    /// Configures the pin. Pulls are set through `OUTDR`, so this also sets the output
    /// latch for `PullUp` and `PullDown`.
    pub fn set_mode(self, mode: Mode) {
        match mode {
            Mode::PullUp => self.set_high(),
            Mode::PullDown => self.set_low(),
            _ => {}
        }
        let regs = self.port.regs();
        let shift = u32::from(self.n % 8) * 4;
        let nibble = mode.nibble() << shift;
        let clear = !(0xF << shift);
        critical_section::with(|_| {
            if self.n < 8 {
                regs.cfglr().modify(|w| *w = Cfglr((w.0 & clear) | nibble));
            } else {
                regs.cfghr().modify(|w| *w = Cfghr((w.0 & clear) | nibble));
            }
        });
    }

    /// Drives the output latch high.
    #[inline(always)]
    pub fn set_high(self) {
        self.port.regs().bshr().write_value(Bshr(self.mask()));
    }

    /// Drives the output latch low.
    #[inline(always)]
    pub fn set_low(self) {
        self.port.regs().bcr().write_value(Bcr(self.mask()));
    }

    /// Drives the output latch to `high`.
    #[inline(always)]
    pub fn set(self, high: bool) {
        if high {
            self.set_high();
        } else {
            self.set_low();
        }
    }

    /// Reads the pin's input level.
    #[inline(always)]
    pub fn is_high(self) -> bool {
        self.port.regs().indr().read().0 & self.mask() != 0
    }
}

/// Builds a whole `CFGLR` or `CFGHR` value from eight per-pin modes, pin 0 (or 8) first.
pub const fn config_word(modes: [Mode; 8]) -> u32 {
    let mut word = 0;
    let mut i = 0;
    while i < 8 {
        word |= modes[i].nibble() << (i * 4);
        i += 1;
    }
    word
}
