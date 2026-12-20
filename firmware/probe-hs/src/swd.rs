//! The SWD engine: SPI1 for whole bytes, bit-banging for the odd bits.
//!
//! # Wiring
//!
//! SPI1 SCK (PA5) drives SWCLK through U4. SPI1 MOSI (PA7) drives `SWDIO_A` through R4
//! (470 Ohm), SPI1 MISO (PA6) reads `SWDIO_A`, and U5 joins `SWDIO_A` to the target's
//! SWDIO in the direction `DIO_DIR` (PB11) selects. So the MCU never turns a pin round
//! itself: at each SWD turnaround it flips `DIO_DIR` and changes PA7 between output and
//! input, which keeps R4 from carrying current while the target drives.
//!
//! # Framing
//!
//! SPI1 runs in mode 3 (clock idles high, data changes on the falling edge, sampled on
//! the rising edge), least significant bit first, 8-bit frames. That matches SWD: the
//! target samples the host's bits on the rising edge, and the host captures the target's
//! bit at the next rising edge. SWD doesn't care how long the clock pauses between edges,
//! so the engine stops the SPI between phases, switches direction, and carries on.
//!
//! An SWD transaction isn't a whole number of bytes: an 8-bit request, then a turnaround
//! and a 3-bit acknowledge, then 32 data bits and a parity bit, then a turnaround. The
//! request and the data go through the SPI; the turnaround, acknowledge and parity bits
//! are bit-banged on the same pins switched to GPIO mode. Switching is one write to
//! GPIOA's `CFGLR`, made while SWCLK is high, so it causes no clock edge.
//!
//! # Clock
//!
//! SPI1 runs from PCLK2, which is 72 MHz (see `clocks` in `main.rs` for why APB2 runs at half
//! the core clock), divided by 2 to 256: 36, 18, 9, 4.5, 2.25, 1.125, 0.5625 and 0.28125 MHz.
//! Below 281.25 kHz the whole transaction is bit-banged.
//!
//! The round trip from the clock edge out to the target's data back at PA6 goes through
//! two translators and the target's output delay, about 15 to 35 ns. At 18 MHz and below
//! the normal sampling point has room for that. At 36 MHz it doesn't, so the engine can
//! turn on SPI1's `HSRXEN`, which moves the sampling point half a clock later (datasheet
//! table 4-28: setup `10 - 0.5 * tSCK` ns, hold `0.5 * tSCK - 4` ns). Which one works on a
//! given target and cable is for the host to find out by reading `DPIDR` with each.

use ch32_hal::pac;
use pac::gpio::regs::{Bcr, Bshr, Cfglr};
use pac::spi::regs::{Ctlr1, Datar, Hscr};

use crate::board::{self, DIO_DIR, SWCLK, SWDIO_IN, SWDIO_OUT};
use crate::gpio::{Mode, config_word};

/// Clock feeding SPI1.
pub const PCLK2_HZ: u32 = crate::clocks::PCLK2_HZ;
/// Core clock, which sets the speed of the bit-banged phases.
const HCLK_HZ: u32 = crate::clocks::HCLK_HZ;
/// Fastest SWD clock this board can run.
pub const MAX_HZ: u32 = PCLK2_HZ / 2;
/// Slowest clock SPI1 can make; below this everything is bit-banged.
pub const MIN_SPI_HZ: u32 = PCLK2_HZ / 256;

/// Request bit: access port rather than debug port.
pub const REQ_APNDP: u8 = 1 << 0;
/// Request bit: read rather than write.
pub const REQ_RNW: u8 = 1 << 1;

/// The acknowledge of one SWD transaction, in CMSIS-DAP's encoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ack {
    /// OK (0b001).
    Ok,
    /// WAIT (0b010).
    Wait,
    /// FAULT (0b100).
    Fault,
    /// Any other pattern, usually 0b111 from an undriven line.
    NoResponse,
    /// The acknowledge was OK but read data failed its parity check.
    ParityError,
}

/// `CFGLR` for SPI phases where the probe drives SWDIO.
const CFG_SPI_OUT: u32 = board::PORTA_LOW_SWD_SPI;
/// `CFGLR` for SPI phases where the target drives SWDIO: PA7 stays an input so R4 carries
/// no current while U5 drives `SWDIO_A`.
const CFG_SPI_IN: u32 = config_word([
    Mode::Analog,
    Mode::Analog,
    Mode::Analog,
    Mode::Analog,
    Mode::Analog,
    Mode::Alternate,
    Mode::Floating,
    Mode::PullUp,
]);
/// `CFGLR` for bit-banged phases where the probe drives SWDIO.
const CFG_GPIO_OUT: u32 = board::PORTA_LOW_SWD_GPIO;
/// `CFGLR` for bit-banged phases where the target drives SWDIO.
const CFG_GPIO_IN: u32 = config_word([
    Mode::Analog,
    Mode::Analog,
    Mode::Analog,
    Mode::Analog,
    Mode::Analog,
    Mode::Output,
    Mode::Floating,
    Mode::PullUp,
]);

/// Configuration set by CMSIS-DAP's `DAP_SWD_Configure` and `DAP_TransferConfigure`.
#[derive(Clone, Copy, Debug)]
pub struct SwdConfig {
    /// Turnaround period in clocks, 1 to 4.
    pub turnaround: u8,
    /// Whether to clock a data phase after a WAIT or FAULT acknowledge (needed when the
    /// target has `CTRL/STAT.ORUNDETECT` set).
    pub data_phase: bool,
    /// Idle clocks, with SWDIO low, after each transaction.
    pub idle_cycles: u8,
}

impl Default for SwdConfig {
    fn default() -> Self {
        Self {
            turnaround: 1,
            data_phase: false,
            idle_cycles: 0,
        }
    }
}

/// The SWD engine. Owns SPI1 and the SWD pins while a session is open.
#[derive(Debug)]
pub struct Swd {
    /// Protocol options.
    pub config: SwdConfig,
    hz: u32,
    /// SPI1 baud-rate field, or `None` when everything is bit-banged.
    spi_br: Option<u8>,
    /// Busy-wait iterations per half clock period in bit-banged phases.
    half_period: u32,
    sample_late: bool,
}

impl Default for Swd {
    fn default() -> Self {
        Self::new()
    }
}

#[inline(always)]
fn port_cfg(word: u32) {
    pac::GPIOA.cfglr().write_value(Cfglr(word));
}

#[inline(always)]
fn clk_low() {
    pac::GPIOA.bcr().write_value(Bcr(SWCLK.mask()));
}

#[inline(always)]
fn clk_high() {
    pac::GPIOA.bshr().write_value(Bshr(SWCLK.mask()));
}

#[inline(always)]
fn dio_out(bit: bool) {
    // BSHR's low half sets bits, its high half clears them.
    let mask = SWDIO_OUT.mask();
    pac::GPIOA
        .bshr()
        .write_value(Bshr(if bit { mask } else { mask << 16 }));
}

#[inline(always)]
fn dio_in() -> bool {
    pac::GPIOA.indr().read().0 & SWDIO_IN.mask() != 0
}

#[inline(always)]
fn spin(iterations: u32) {
    for _ in 0..iterations {
        // SAFETY: `nop` has no effect beyond taking time.
        unsafe { core::arch::asm!("nop") };
    }
}

/// Even parity of a 32-bit value, as SWD sends it.
#[inline(always)]
pub const fn parity(value: u32) -> bool {
    value.count_ones() & 1 == 1
}

/// The 8-bit SWD request header for a CMSIS-DAP request byte (bit 0 `APnDP`, bit 1 `RnW`,
/// bits 2 and 3 `A[3:2]`), least significant bit first on the wire: start, `APnDP`, `RnW`,
/// `A2`, `A3`, parity, stop, park.
#[inline(always)]
pub const fn header(request: u8) -> u8 {
    let bits = request & 0x0F;
    let parity = (bits.count_ones() & 1) as u8;
    0x81 | (bits << 1) | (parity << 5)
}

impl Swd {
    /// An engine at 4.5 MHz with default protocol options. Nothing is touched until
    /// [`Swd::enable`].
    pub const fn new() -> Self {
        Self {
            config: SwdConfig {
                turnaround: 1,
                data_phase: false,
                idle_cycles: 0,
            },
            hz: PCLK2_HZ / 16,
            spi_br: Some(3),
            half_period: 2,
            sample_late: false,
        }
    }

    /// Picks the fastest clock at or below `hz` and returns it.
    ///
    /// Takes effect at the next [`Swd::enable`], or at once if the engine is enabled.
    pub fn set_clock(&mut self, hz: u32) -> u32 {
        let hz = hz.clamp(1_000, MAX_HZ);
        if hz >= MIN_SPI_HZ {
            // f = PCLK2 / 2^(br + 1).
            let mut br = 0u8;
            while br < 7 && (PCLK2_HZ >> (br + 1)) > hz {
                br += 1;
            }
            self.spi_br = Some(br);
            self.hz = PCLK2_HZ >> (br + 1);
        } else {
            self.spi_br = None;
            self.hz = hz;
        }
        // About 3 core cycles per busy-wait iteration and about 6 cycles of GPIO access per
        // half period.
        self.half_period = (HCLK_HZ / (2 * self.hz)).saturating_sub(6) / 3;
        // Late sampling by default only where the normal point has no room (see module
        // documentation); the host can override it.
        self.sample_late = self.hz > 18_000_000;
        self.apply_spi_config();
        self.hz
    }

    /// Chooses SPI1's late sampling point (`HSRXEN`) instead of the default for the clock.
    pub fn set_sample_late(&mut self, late: bool) {
        self.sample_late = late;
        self.apply_spi_config();
    }

    fn apply_spi_config(&self) {
        let spi = pac::SPI1;
        let mut cr = Ctlr1(0);
        cr.set_cpha(true);
        cr.set_cpol(true);
        cr.set_mstr(true);
        cr.set_lsbfirst(true);
        cr.set_ssm(true);
        cr.set_ssi(true);
        cr.set_br(pac::spi::vals::BaudRate::from_bits(
            self.spi_br.unwrap_or(7),
        ));
        // BR may only change while the SPI is off.
        spi.ctlr1().write_value(cr);
        let mut hs = Hscr(0);
        hs.set_hsrxen(self.sample_late);
        spi.hscr().write_value(hs);
        cr.set_spe(true);
        spi.ctlr1().write_value(cr);
    }

    /// Takes the pins for SWD: SWCLK high, SWDIO driven high by the probe.
    pub fn enable(&mut self) {
        pac::RCC.apb2pcenr().modify(|w| w.set_spi1en(true));
        board::enable_target_drive();
        clk_high();
        dio_out(true);
        port_cfg(CFG_GPIO_OUT);
        DIO_DIR.set_high();
        self.apply_spi_config();
    }

    /// Releases the pins and stops SPI1.
    pub fn disable(&mut self) {
        pac::SPI1.ctlr1().write_value(Ctlr1(0));
        board::disable_target_drive();
    }

    #[inline(always)]
    fn bit_out(&self, bit: bool) {
        dio_out(bit);
        clk_low();
        spin(self.half_period);
        clk_high();
        spin(self.half_period);
    }

    #[inline(always)]
    fn bit_in(&self) -> bool {
        clk_low();
        spin(self.half_period);
        let bit = dio_in();
        clk_high();
        spin(self.half_period);
        bit
    }

    /// Sends bytes through SPI1 and returns what came back, one byte per element.
    /// The pins must already be in an SPI configuration.
    #[inline(always)]
    fn spi_bytes(&self, tx: u32, count: usize) -> u32 {
        let spi = pac::SPI1;
        let mut rx = 0u32;
        // Keep one byte in flight: write the next byte once the transmit buffer is free,
        // read each byte as soon as it arrives. At 36 MHz a byte is 32 core cycles, so the
        // receive buffer must be emptied promptly; callers mask interrupts around SPI
        // phases (see `needs_masking`) so nothing delays that.
        spi.datar().write_value(Datar(tx & 0xFF));
        for i in 0..count {
            if i + 1 < count {
                while !spi.statr().read().txe() {}
                spi.datar().write_value(Datar((tx >> (8 * (i + 1))) & 0xFF));
            }
            while !spi.statr().read().rxne() {}
            rx |= (spi.datar().read().0 & 0xFF) << (8 * i);
        }
        while spi.statr().read().bsy() {}
        rx
    }

    /// Clocks out `count` bits of `value`, least significant first, with the probe driving.
    fn out_bits(&self, value: u32, count: u32) {
        for i in 0..count {
            self.bit_out(value >> i & 1 != 0);
        }
    }

    /// Clocks in `count` bits with the target driving, least significant first.
    fn in_bits(&self, count: u32) -> u32 {
        let mut value = 0;
        for i in 0..count {
            value |= u32::from(self.bit_in()) << i;
        }
        value
    }

    /// Sends one byte with the probe driving and leaves the pins in GPIO-out mode.
    #[inline(always)]
    fn send_byte(&self, byte: u8) {
        if self.spi_br.is_some() {
            port_cfg(CFG_SPI_OUT);
            self.spi_bytes(u32::from(byte), 1);
            port_cfg(CFG_GPIO_OUT);
        } else {
            self.out_bits(u32::from(byte), 8);
        }
    }

    /// Hands SWDIO to the target: PA7 lets go of `SWDIO_A`, then U5 drives it.
    #[inline(always)]
    fn turn_to_target(&self) {
        port_cfg(CFG_GPIO_IN);
        DIO_DIR.set_low();
    }

    /// Takes SWDIO back: PA7 drives `level`, then U5 drives the target. For the moment
    /// between the two, PA7 and U5 both drive `SWDIO_A`; R4 limits that to a few mA.
    #[inline(always)]
    fn turn_to_probe(&self, level: bool) {
        dio_out(level);
        port_cfg(CFG_GPIO_OUT);
        DIO_DIR.set_high();
    }

    fn idle(&self) {
        if self.config.idle_cycles > 0 {
            self.out_bits(0, u32::from(self.config.idle_cycles));
        }
        dio_out(true);
    }

    /// Runs one SWD transaction. `request` uses CMSIS-DAP's request bits (0 `APnDP`,
    /// 1 `RnW`, 2-3 `A[3:2]`); `data` is the value to write, or receives the value read.
    ///
    /// Access-port reads are posted by the target: the value returned is the previous
    /// access-port read's (see [`crate::transfer`]).
    pub fn transfer(&self, request: u8, data: &mut u32) -> Ack {
        if self.needs_masking() {
            critical_section::with(|_| self.transfer_inner(request, data))
        } else {
            self.transfer_inner(request, data)
        }
    }

    /// Whether SPI phases must run with interrupts masked. [`Self::spi_bytes`] keeps a
    /// second byte in flight, so an interrupt that lasts longer than that byte (a few
    /// microseconds at the faster clocks, tens at the slowest SPI clock) lets SPI1's
    /// receive buffer overrun and loses a byte of the target's answer. Interrupt length
    /// isn't bounded, so this holds at every SPI clock, not only the fast ones. The
    /// bit-banged path has no buffer to overrun.
    fn needs_masking(&self) -> bool {
        self.spi_br.is_some()
    }

    fn transfer_inner(&self, request: u8, data: &mut u32) -> Ack {
        let read = request & REQ_RNW != 0;
        let trn = u32::from(self.config.turnaround);

        self.send_byte(header(request));
        self.turn_to_target();
        self.in_bits(trn);
        let ack = self.in_bits(3);

        match ack {
            0b001 if read => {
                let value = if self.spi_br.is_some() {
                    port_cfg(CFG_SPI_IN);
                    let v = self.spi_bytes(u32::MAX, 4);
                    port_cfg(CFG_GPIO_IN);
                    v
                } else {
                    self.in_bits(32)
                };
                let parity_bit = self.bit_in();
                self.in_bits(trn);
                self.turn_to_probe(false);
                self.idle();
                if parity_bit != parity(value) {
                    return Ack::ParityError;
                }
                *data = value;
                Ack::Ok
            }
            0b001 => {
                self.in_bits(trn);
                self.turn_to_probe(false);
                if self.spi_br.is_some() {
                    port_cfg(CFG_SPI_OUT);
                    self.spi_bytes(*data, 4);
                    port_cfg(CFG_GPIO_OUT);
                } else {
                    self.out_bits(*data, 32);
                }
                self.bit_out(parity(*data));
                self.idle();
                Ack::Ok
            }
            0b010 | 0b100 => {
                if self.config.data_phase && read {
                    self.in_bits(33);
                }
                self.in_bits(trn);
                self.turn_to_probe(false);
                if self.config.data_phase && !read {
                    self.out_bits(0, 32);
                    self.bit_out(false);
                }
                dio_out(true);
                if ack == 0b010 { Ack::Wait } else { Ack::Fault }
            }
            _ => {
                // Nobody answered: let a full data phase and turnaround go by before
                // driving again, as CMSIS-DAP's reference firmware does.
                self.in_bits(33 + trn);
                self.turn_to_probe(true);
                Ack::NoResponse
            }
        }
    }

    /// Clocks out a raw bit sequence with the probe driving (line resets, the JTAG-to-SWD
    /// and dormant wake-up sequences). `bits` is least significant bit of `bits[0]` first.
    pub fn sequence(&self, bits: &[u8], count: usize) {
        critical_section::with(|_| {
            let whole = if self.spi_br.is_some() { count / 8 } else { 0 };
            if whole > 0 {
                port_cfg(CFG_SPI_OUT);
                for chunk in bits[..whole].chunks(4) {
                    let mut word = 0u32;
                    for (i, b) in chunk.iter().enumerate() {
                        word |= u32::from(*b) << (8 * i);
                    }
                    self.spi_bytes(word, chunk.len());
                }
                port_cfg(CFG_GPIO_OUT);
            }
            for i in whole * 8..count {
                self.bit_out(bits[i / 8] >> (i % 8) & 1 != 0);
            }
        });
    }

    /// Clocks `count` bits with the target driving and stores them least significant bit
    /// first; for CMSIS-DAP's `DAP_SWD_Sequence` input sequences.
    pub fn sequence_in(&self, out: &mut [u8], count: usize) {
        critical_section::with(|_| {
            self.turn_to_target();
            for i in 0..count {
                if i % 8 == 0 {
                    out[i / 8] = 0;
                }
                out[i / 8] |= u8::from(self.bit_in()) << (i % 8);
            }
            self.turn_to_probe(true);
        });
    }
}
