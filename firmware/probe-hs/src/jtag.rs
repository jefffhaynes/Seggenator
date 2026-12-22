//! The JTAG engine: SPI2 for long shifts, bit-banging for state changes.
//!
//! # Wiring
//!
//! SPI2 SCK (PB13) drives TCK through R5 (220 Ohm) onto `SWCLK_A`, the same translator (U4)
//! as SWD's clock, so PA5 must be an input in JTAG mode. SPI2 MOSI (PB15) drives TDI
//! through U6, SPI2 MISO (PB14) reads TDO from U7. TMS is SWDIO's line: PA7 drives it as a
//! GPIO through R4 and U5, with `DIO_DIR` held high for the whole session.
//!
//! # Framing
//!
//! JTAG changes TDI and TMS on the falling edge of TCK and samples them on the rising edge;
//! the target changes TDO on the falling edge. SPI2 in mode 3 (clock idles high, data out
//! on the falling edge) matches that. TMS can't come from the SPI, so the SPI only shifts
//! the whole bytes of a scan, during which TMS stays low; the bits that move the TAP between
//! states, and the last bit of each scan (which needs TMS high), are bit-banged on the same
//! pins switched to GPIO mode.
//!
//! # Clock
//!
//! SPI2 runs from PCLK1 (144 MHz) divided by 4 to 256: 36, 18, 9, 4.5, 2.25, 1.125 and
//! 0.5625 MHz (divide by 2 is past the GPIOs' 50 MHz rating). Below 562.5 kHz everything is
//! bit-banged.
//!
//! TDO leaves the target on a falling edge, so with normal sampling (at the next rising edge)
//! the round trip through the translators has half a clock. SPI2's `HSRXEN` moves sampling
//! half a clock later, to just before the next falling edge, which gives it a whole clock
//! less the 10 ns setup time. Since the target can't change TDO before that falling edge,
//! late sampling is always safe for JTAG and the engine always uses it.

use ch32_hal::pac;
use pac::gpio::regs::{Bcr, Bshr, Cfghr, Cfglr};
use pac::spi::regs::{Ctlr1, Datar, Hscr};

use crate::board::{self, DIO_DIR, SWDIO_OUT, TCK, TDI, TDO};

/// Clock feeding SPI2.
pub const PCLK1_HZ: u32 = crate::clocks::PCLK1_HZ;
/// Fastest JTAG clock this board can run.
pub const MAX_HZ: u32 = PCLK1_HZ / 4;
/// Slowest clock SPI2 can make; below this everything is bit-banged.
pub const MIN_SPI_HZ: u32 = PCLK1_HZ / 256;

/// Most devices a scan chain may have.
pub const MAX_DEVICES: usize = 8;

/// JTAG-DP instruction selecting the debug-port access register.
pub const IR_DPACC: u32 = 0xA;
/// JTAG-DP instruction selecting the access-port access register.
pub const IR_APACC: u32 = 0xB;

/// JTAG-DP acknowledge: the previous access completed (or faulted; see `CTRL/STAT`).
pub const ACK_OK_FAULT: u8 = 0b010;
/// JTAG-DP acknowledge: the previous access is still in progress; this one was ignored.
pub const ACK_WAIT: u8 = 0b001;

/// The scan chain, as CMSIS-DAP's `DAP_JTAG_Configure` describes it. Device 0 is the one
/// nearest TDO.
#[derive(Clone, Copy, Debug)]
pub struct Chain {
    /// Number of devices.
    pub count: u8,
    /// The device being debugged.
    pub index: u8,
    /// Instruction register length of each device.
    pub ir_len: [u8; MAX_DEVICES],
}

impl Chain {
    const fn single() -> Self {
        let mut ir_len = [0; MAX_DEVICES];
        ir_len[0] = 4;
        Self {
            count: 1,
            index: 0,
            ir_len,
        }
    }

    /// Instruction bits of the devices between the selected one and TDO.
    pub fn ir_before(&self) -> u32 {
        self.ir_len[..usize::from(self.index)]
            .iter()
            .map(|&l| u32::from(l))
            .sum()
    }

    /// Instruction bits of the devices between the selected one and TDI.
    pub fn ir_after(&self) -> u32 {
        self.ir_len[usize::from(self.index) + 1..usize::from(self.count)]
            .iter()
            .map(|&l| u32::from(l))
            .sum()
    }

    /// Bypass bits between the selected device and TDO.
    pub fn dr_before(&self) -> u32 {
        u32::from(self.index)
    }

    /// Bypass bits between the selected device and TDI.
    pub fn dr_after(&self) -> u32 {
        u32::from(self.count - self.index - 1)
    }
}

/// The JTAG engine. Owns SPI2 and the JTAG pins while a session is open.
#[derive(Debug)]
pub struct Jtag {
    /// The scan chain.
    pub chain: Chain,
    /// Idle clocks in Run-Test/Idle after each access-port or debug-port access.
    pub idle_cycles: u8,
    hz: u32,
    spi_br: Option<u8>,
    half_period: u32,
    /// The instruction loaded into the selected device, to skip repeated IR scans. `None`
    /// when it isn't known (see [`Jtag::forget_instruction`]).
    ir: Option<u32>,
}

impl Default for Jtag {
    fn default() -> Self {
        Self::new()
    }
}

#[inline(always)]
fn tck_low() {
    pac::GPIOB.bcr().write_value(Bcr(TCK.mask()));
}

#[inline(always)]
fn tck_high() {
    pac::GPIOB.bshr().write_value(Bshr(TCK.mask()));
}

#[inline(always)]
fn tms(bit: bool) {
    let mask = SWDIO_OUT.mask();
    pac::GPIOA
        .bshr()
        .write_value(Bshr(if bit { mask } else { mask << 16 }));
}

#[inline(always)]
fn tdi(bit: bool) {
    let mask = TDI.mask();
    pac::GPIOB
        .bshr()
        .write_value(Bshr(if bit { mask } else { mask << 16 }));
}

#[inline(always)]
fn tdo() -> bool {
    pac::GPIOB.indr().read().0 & TDO.mask() != 0
}

#[inline(always)]
fn port_b_cfg(word: u32) {
    pac::GPIOB.cfghr().write_value(Cfghr(word));
}

fn spin(iterations: u32) {
    for _ in 0..iterations {
        // SAFETY: `nop` has no effect beyond taking time.
        unsafe { core::arch::asm!("nop") };
    }
}

impl Jtag {
    /// An engine at 4.5 MHz for a single-device chain. Nothing is touched until
    /// [`Jtag::enable`].
    pub const fn new() -> Self {
        Self {
            chain: Chain::single(),
            idle_cycles: 0,
            hz: PCLK1_HZ / 32,
            spi_br: Some(4),
            half_period: 2,
            ir: None,
        }
    }

    /// Picks the fastest clock at or below `hz` and returns it.
    pub fn set_clock(&mut self, hz: u32) -> u32 {
        let hz = hz.clamp(1_000, MAX_HZ);
        if hz >= MIN_SPI_HZ {
            // f = PCLK1 / 2^(br + 1); br = 1 is 36 MHz.
            let mut br = 1u8;
            while br < 7 && (PCLK1_HZ >> (br + 1)) > hz {
                br += 1;
            }
            self.spi_br = Some(br);
            self.hz = PCLK1_HZ >> (br + 1);
        } else {
            self.spi_br = None;
            self.hz = hz;
        }
        self.half_period = (crate::clocks::HCLK_HZ / (2 * self.hz)).saturating_sub(6) / 3;
        self.apply_spi_config();
        self.hz
    }

    fn apply_spi_config(&self) {
        let spi = pac::SPI2;
        let mut cr = Ctlr1(0);
        cr.set_cpha(true);
        cr.set_cpol(true);
        cr.set_mstr(true);
        cr.set_lsbfirst(true);
        // Software NSS: PB12, SPI2's hardware NSS pin, is TPWR_EN.
        cr.set_ssm(true);
        cr.set_ssi(true);
        cr.set_br(pac::spi::vals::BaudRate::from_bits(
            self.spi_br.unwrap_or(7),
        ));
        spi.ctlr1().write_value(cr);
        let mut hs = Hscr(0);
        hs.set_hsrxen(true);
        spi.hscr().write_value(hs);
        cr.set_spe(true);
        spi.ctlr1().write_value(cr);
    }

    /// Takes the pins for JTAG: TCK high, TMS high, TDI high, TAP state unchanged.
    pub fn enable(&mut self) {
        pac::RCC.apb1pcenr().modify(|w| w.set_spi2en(true));
        // PA5 lets go of SWCLK_A before PB13 starts driving it through R5.
        tms(true);
        pac::GPIOA.cfglr().write_value(Cfglr(board::PORTA_LOW_JTAG));
        tck_high();
        tdi(true);
        port_b_cfg(board::PORTB_HIGH_JTAG_GPIO);
        board::enable_target_drive();
        DIO_DIR.set_high();
        self.apply_spi_config();
        self.ir = None;
    }

    /// Releases the pins and stops SPI2.
    pub fn disable(&mut self) {
        pac::SPI2.ctlr1().write_value(Ctlr1(0));
        board::disable_target_drive();
        self.ir = None;
    }

    /// One TCK cycle with the given TMS and TDI; returns TDO as sampled before the rising
    /// edge.
    #[inline(always)]
    fn cycle(&self, tms_bit: bool, tdi_bit: bool) -> bool {
        tms(tms_bit);
        tdi(tdi_bit);
        tck_low();
        spin(self.half_period);
        let bit = tdo();
        tck_high();
        spin(self.half_period);
        bit
    }

    /// Makes the next access load its instruction even if it was the last one loaded.
    ///
    /// The instruction is lost when the TAP is reset, which the host can do with a TMS
    /// sequence, nTRST or nRESET, and the target can do by itself at any time (a watchdog, a
    /// brown-out). So a loaded instruction is only relied on within one batch of accesses.
    pub fn forget_instruction(&mut self) {
        self.ir = None;
    }

    /// Selects the device that accesses go to; returns whether the chain has it. The device
    /// selected before is in BYPASS from the next instruction scan on.
    pub fn select(&mut self, index: u8) -> bool {
        if index >= self.chain.count {
            return false;
        }
        self.chain.index = index;
        self.ir = None;
        true
    }

    /// Clocks a TMS sequence with TDI high, least significant bit first.
    pub fn tms_sequence(&self, bits: u32, count: u32) {
        for i in 0..count {
            self.cycle(bits >> i & 1 != 0, true);
        }
    }

    /// Shifts whole bytes through SPI2 with TMS low. The pins must be in GPIO mode with TCK
    /// high; they are left that way.
    fn spi_shift(&self, tx: u64, bytes: u32) -> u64 {
        let spi = pac::SPI2;
        tms(false);
        port_b_cfg(board::PORTB_HIGH_JTAG_SPI);
        let mut rx = 0u64;
        spi.datar().write_value(Datar((tx & 0xFF) as u32));
        for i in 0..bytes {
            if i + 1 < bytes {
                while !spi.statr().read().txe() {}
                spi.datar()
                    .write_value(Datar((tx >> (8 * (i + 1)) & 0xFF) as u32));
            }
            while !spi.statr().read().rxne() {}
            rx |= u64::from(spi.datar().read().0 & 0xFF) << (8 * i);
        }
        while spi.statr().read().bsy() {}
        port_b_cfg(board::PORTB_HIGH_JTAG_GPIO);
        rx
    }

    /// Shifts up to 64 bits in a Shift-IR or Shift-DR state, least significant first, and
    /// returns what came out of TDO. With `exit`, TMS goes high on the last bit, which moves
    /// the TAP to Exit1.
    pub fn shift(&self, value: u64, count: u32, exit: bool) -> u64 {
        let spi_bytes = if self.spi_br.is_some() {
            count.saturating_sub(u32::from(exit)) / 8
        } else {
            0
        };
        let mut out = 0u64;
        if spi_bytes > 0 {
            out = self.spi_shift(value, spi_bytes);
        }
        for i in spi_bytes * 8..count {
            let last = i + 1 == count;
            let bit = self.cycle(exit && last, value >> i & 1 != 0);
            out |= u64::from(bit) << i;
        }
        out
    }

    /// Shifts `count` ones, as the instruction or data of bypassed devices.
    fn shift_ones(&self, count: u32, exit: bool) {
        let mut left = count;
        while left > 0 {
            let n = left.min(64);
            self.shift(u64::MAX, n, exit && n == left);
            left -= n;
        }
    }

    /// Loads an instruction into the selected device, putting the others in BYPASS. Starts
    /// and ends in Run-Test/Idle.
    pub fn ir_scan(&mut self, ir: u32) {
        if self.ir == Some(ir) {
            return;
        }
        let before = self.chain.ir_before();
        let after = self.chain.ir_after();
        let len = u32::from(self.chain.ir_len[usize::from(self.chain.index)]);
        // Select-DR, Select-IR, Capture-IR, Shift-IR.
        self.tms_sequence(0b0011, 4);
        self.shift_ones(before, false);
        self.shift(u64::from(ir), len, after == 0);
        self.shift_ones(after, true);
        // Update-IR, Run-Test/Idle.
        self.tms_sequence(0b01, 2);
        self.ir = Some(ir);
    }

    /// Scans `len` bits (at most 62, leaving room for bypass bits) through the selected
    /// device's data register. Starts and ends in Run-Test/Idle.
    pub fn dr_scan(&self, value: u64, len: u32) -> u64 {
        let before = self.chain.dr_before();
        let after = self.chain.dr_after();
        // Select-DR, Capture-DR, Shift-DR.
        self.tms_sequence(0b001, 3);
        // Bypassed devices nearer TDO shift first and hold one zero each.
        let total = before + len + after;
        let out = self.shift(value << before, total, true);
        // Update-DR, Run-Test/Idle.
        self.tms_sequence(0b01, 2);
        out >> before & ((1u64 << len) - 1)
    }

    /// One JTAG-DP access: `request` uses CMSIS-DAP's request bits (0 `APnDP`, 1 `RnW`,
    /// 2-3 `A[3:2]`). Returns the acknowledge and the 32 bits captured, which for a read are
    /// the result of the *previous* access (JTAG-DP posts every read).
    pub fn dp_access(&mut self, request: u8, data: u32) -> (u8, u32) {
        let ir = if request & 1 != 0 { IR_APACC } else { IR_DPACC };
        self.ir_scan(ir);
        let rnw = u64::from(request >> 1 & 1);
        let addr = u64::from(request >> 2 & 3);
        let out = self.dr_scan(u64::from(data) << 3 | addr << 1 | rnw, 35);
        self.tms_sequence(0, u32::from(self.idle_cycles));
        ((out & 0b111) as u8, (out >> 3) as u32)
    }

    /// Reads the IDCODE of the selected device: resets every TAP (which selects IDCODE, or
    /// BYPASS on devices without one), then scans the data registers.
    pub fn read_idcode(&mut self) -> u32 {
        // Test-Logic-Reset, then Run-Test/Idle.
        self.tms_sequence(0b01_1111, 6);
        self.ir = None;
        self.tms_sequence(0b001, 3);
        let before = self.chain.dr_before();
        let mut left = before;
        while left > 0 {
            let n = left.min(64);
            self.shift(0, n, false);
            left -= n;
        }
        let id = self.shift(0, 32, true) as u32;
        self.tms_sequence(0b01, 2);
        id
    }

    /// Runs one CMSIS-DAP `DAP_JTAG_Sequence` item: `info` bits 0-5 are the clock count
    /// (0 means 64), bit 6 the TMS level, bit 7 whether to capture TDO. TDI bits come from
    /// `tdi`, least significant first; returns the captured TDO bits.
    pub fn raw_sequence(&mut self, info: u8, tdi_bits: u64) -> u64 {
        let count = match info & 0x3F {
            0 => 64,
            n => u32::from(n),
        };
        let tms_bit = info & 0x40 != 0;
        self.ir = None;
        let mut out = 0;
        for i in 0..count {
            let bit = self.cycle(tms_bit, tdi_bits >> i & 1 != 0);
            out |= u64::from(bit) << i;
        }
        out
    }
}
