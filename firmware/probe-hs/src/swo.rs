//! SWO capture.
//!
//! SWO arrives on the TDO line (pin 13 of the 20-pin header, through U7), which reaches the
//! MCU on two package pins: PB14 (SPI2 MISO, for JTAG) and pin 18, which carries both PA8
//! and PC9.
//!
//! * NRZ (UART) SWO uses USART1's receiver on PA8 (remap 2). USART1 runs from PCLK2
//!   (72 MHz) with 16x oversampling, so the fastest rate is 4.5 Mbaud. Remap 2 also puts
//!   USART1's TX on PB15 (JTAG TDI) and CTS on PA5 (SWCLK), so the transmitter and CTS stay
//!   off. DMA1 channel 5 fills a ring buffer.
//! * Manchester SWO would use timer input capture on the same package pin: TIM1 channel 1
//!   on PA8 (DMA1 channel 2, which SPI1 RX would also want if the SWD engine ever moved to
//!   DMA) or TIM8 channel 4 on PC9 (DMA2 channel 2, free). Not implemented yet. Both
//!   timers count at 144 MHz. Their break inputs (TIM1: PB12, `TPWR_EN`; TIM8: PA6, SWDIO)
//!   carry other signals, so neither timer may enable its break function.
//!
//! JTAG and SWO don't run together (SWO is an SWD feature), so sharing the TDO line costs
//! nothing.

use ch32_hal::pac;
use pac::dma::vals::{Dir, Pl, Size};
use pac::usart::regs::{Brr, Ctlr1, Ctlr3};

use crate::board::{SWO, SWO_ALT};
use crate::gpio::Mode;

/// Fastest NRZ rate USART1 can receive.
pub const MAX_BAUD: u32 = crate::clocks::PCLK2_HZ / 16;

/// Size of the capture ring.
pub const RING_LEN: usize = 4096;

/// DMA1 channel 5 (index 4) carries USART1 RX.
const DMA_CH: usize = 4;

/// The capture ring, written by DMA.
static mut RING: [u8; RING_LEN] = [0; RING_LEN];

/// SWO capture state.
#[derive(Debug)]
pub struct Swo {
    baud: u32,
    running: bool,
    /// Ring index up to which data has been handed out.
    read_pos: usize,
    /// Set when the ring overflowed since the last status read.
    overrun: bool,
}

impl Default for Swo {
    fn default() -> Self {
        Self::new()
    }
}

impl Swo {
    /// Idle, at 1 Mbaud.
    pub const fn new() -> Self {
        Self {
            baud: 1_000_000,
            running: false,
            read_pos: 0,
            overrun: false,
        }
    }

    /// Sets the NRZ rate; returns the rate actually used, or 0 if out of range.
    pub fn set_baud(&mut self, baud: u32) -> u32 {
        if baud == 0 || baud > MAX_BAUD {
            return 0;
        }
        let div = (crate::clocks::PCLK2_HZ + baud / 2) / baud;
        self.baud = crate::clocks::PCLK2_HZ / div;
        if self.running {
            pac::USART1.brr().write_value(Brr(div));
        }
        self.baud
    }

    /// Whether capture is running.
    pub fn running(&self) -> bool {
        self.running
    }

    /// Starts NRZ capture.
    pub fn start(&mut self) {
        let rcc = pac::RCC;
        rcc.apb2pcenr().modify(|w| {
            w.set_afioen(true);
            w.set_usart1en(true);
        });
        rcc.ahbpcenr().modify(|w| w.set_dma1en(true));
        // USART1 remap 2: RX on PA8.
        pac::AFIO.pcfr1().modify(|w| w.set_usart1_rm(false));
        pac::AFIO.pcfr2().modify(|w| w.set_usart1_rm2(true));
        SWO_ALT.set_mode(Mode::Floating);
        SWO.set_mode(Mode::PullUp);

        let usart = pac::USART1;
        usart.ctlr1().write_value(Ctlr1(0));
        let div = (crate::clocks::PCLK2_HZ + self.baud / 2) / self.baud;
        usart.brr().write_value(Brr(div));
        let mut c3 = Ctlr3(0);
        c3.set_dmar(true);
        usart.ctlr3().write_value(c3);

        let ch = pac::DMA1.ch(DMA_CH);
        ch.cr().write(|w| w.set_en(false));
        ch.par().write_value(usart.datar().as_ptr() as u32);
        ch.mar().write_value(core::ptr::addr_of_mut!(RING) as u32);
        ch.ndtr().write(|w| w.set_ndt(RING_LEN as u16));
        ch.cr().write(|w| {
            w.set_dir(Dir::FROMPERIPHERAL);
            w.set_circ(true);
            w.set_minc(true);
            w.set_psize(Size::BITS8);
            w.set_msize(Size::BITS8);
            w.set_pl(Pl::HIGH);
            w.set_en(true);
        });

        let mut c1 = Ctlr1(0);
        c1.set_re(true);
        c1.set_ue(true);
        usart.ctlr1().write_value(c1);
        self.read_pos = 0;
        self.overrun = false;
        self.running = true;
    }

    /// Stops capture; buffered data stays readable.
    pub fn stop(&mut self) {
        pac::USART1.ctlr1().write_value(Ctlr1(0));
        pac::DMA1.ch(DMA_CH).cr().modify(|w| w.set_en(false));
        self.running = false;
    }

    fn write_pos(&self) -> usize {
        let left = usize::from(pac::DMA1.ch(DMA_CH).ndtr().read().ndt());
        (RING_LEN - left) % RING_LEN
    }

    /// Bytes captured and not yet handed out.
    pub fn available(&self) -> usize {
        (self.write_pos() + RING_LEN - self.read_pos) % RING_LEN
    }

    /// Whether data was lost since the last call.
    pub fn take_overrun(&mut self) -> bool {
        let overrun = self.overrun || pac::USART1.statr().read().ore();
        self.overrun = false;
        overrun
    }

    /// Copies captured bytes into `out`; returns how many.
    pub fn read(&mut self, out: &mut [u8]) -> usize {
        let n = self.available().min(out.len());
        for (i, byte) in out[..n].iter_mut().enumerate() {
            let pos = (self.read_pos + i) % RING_LEN;
            // SAFETY: DMA only writes ahead of `write_pos`; these bytes are behind it.
            *byte = unsafe {
                core::ptr::addr_of!(RING)
                    .cast::<u8>()
                    .add(pos)
                    .read_volatile()
            };
        }
        self.read_pos = (self.read_pos + n) % RING_LEN;
        n
    }
}
