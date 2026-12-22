//! The virtual COM port: UART4 bridged to a USB CDC-ACM interface.
//!
//! * RX: PC11 (UART4 RX) from U8, header pin 17. DMA2 channel 3 fills a ring buffer.
//! * TX: PC10 (UART4 TX) through R6 (220 Ohm) onto `TDI_A`, then U6 to header pin 5 (TDI).
//!
//! TX shares the TDI line, so it only works during an SWD session: it needs `TGT_OE` high
//! (U6 drives the target only then, and drives `TDI_A` from the target side otherwise), and
//! in JTAG mode PB15 drives `TDI_A`. Outside those times PC10 stays an input. A VCOM-only
//! mode would have to raise `TGT_OE`, which also drives SWCLK and nTRST.
//!
//! UART4 runs from PCLK1 (144 MHz) with 16x oversampling: up to 9 Mbaud.

use ch32_hal::pac;
use pac::dma::vals::{Dir, Pl, Size};
use pac::usart::regs::{Brr, Ctlr1, Ctlr3, Datar};

use crate::board::{VCOM_RX, VCOM_TX};
use crate::gpio::Mode;

/// Fastest rate UART4 supports.
pub const MAX_BAUD: u32 = crate::clocks::PCLK1_HZ / 16;
/// Size of the receive ring.
pub const RING_LEN: usize = 1024;
/// DMA2 channel 3 (index 2) carries UART4 RX.
const DMA_RX_CH: usize = 2;

static mut RING: [u8; RING_LEN] = [0; RING_LEN];

/// VCOM state.
#[derive(Debug)]
pub struct Vcom {
    read_pos: usize,
}

impl Default for Vcom {
    fn default() -> Self {
        Self::new()
    }
}

impl Vcom {
    /// Not started.
    pub const fn new() -> Self {
        Self { read_pos: 0 }
    }

    /// Starts the receiver at `baud`, 8N1. TX stays off until [`Vcom::set_tx_enabled`].
    pub fn start(&mut self, baud: u32) {
        let rcc = pac::RCC;
        rcc.apb1pcenr().modify(|w| w.set_usart4en(true));
        rcc.ahbpcenr().modify(|w| w.set_dma2en(true));
        VCOM_RX.set_mode(Mode::PullUp);

        let uart = pac::USART4;
        uart.ctlr1().write_value(Ctlr1(0));
        self.set_baud(baud);
        let mut c3 = Ctlr3(0);
        c3.set_dmar(true);
        uart.ctlr3().write_value(c3);

        let ch = pac::DMA2.ch(DMA_RX_CH);
        ch.cr().write(|w| w.set_en(false));
        ch.par().write_value(uart.datar().as_ptr() as u32);
        ch.mar().write_value(core::ptr::addr_of_mut!(RING) as u32);
        ch.ndtr().write(|w| w.set_ndt(RING_LEN as u16));
        ch.cr().write(|w| {
            w.set_dir(Dir::FROMPERIPHERAL);
            w.set_circ(true);
            w.set_minc(true);
            w.set_psize(Size::BITS8);
            w.set_msize(Size::BITS8);
            w.set_pl(Pl::MEDIUM);
            w.set_en(true);
        });

        let mut c1 = Ctlr1(0);
        c1.set_re(true);
        c1.set_te(true);
        c1.set_ue(true);
        uart.ctlr1().write_value(c1);
        self.read_pos = 0;
    }

    /// Sets the rate, clamped to what UART4 can do.
    pub fn set_baud(&mut self, baud: u32) {
        let baud = baud.clamp(300, MAX_BAUD);
        let div = (crate::clocks::PCLK1_HZ + baud / 2) / baud;
        pac::USART4.brr().write_value(Brr(div));
    }

    /// Connects or disconnects UART4 TX from `TDI_A`. The caller decides when that is
    /// allowed (not in JTAG mode). Ending a debug session disconnects it as well, in
    /// [`disable_target_drive`](crate::board::disable_target_drive), so this has to be
    /// called again before sending in the next one. Calling it when nothing changes is
    /// harmless, even while a byte is on its way out.
    pub fn set_tx_enabled(&self, enabled: bool) {
        VCOM_TX.set_high();
        VCOM_TX.set_mode(if enabled {
            Mode::Alternate
        } else {
            Mode::PullUp
        });
    }

    /// Bytes received and not yet read.
    pub fn available(&self) -> usize {
        let left = usize::from(pac::DMA2.ch(DMA_RX_CH).ndtr().read().ndt());
        let write_pos = (RING_LEN - left) % RING_LEN;
        (write_pos + RING_LEN - self.read_pos) % RING_LEN
    }

    /// Copies received bytes into `out`; returns how many.
    pub fn read(&mut self, out: &mut [u8]) -> usize {
        let n = self.available().min(out.len());
        for (i, byte) in out[..n].iter_mut().enumerate() {
            let pos = (self.read_pos + i) % RING_LEN;
            // SAFETY: DMA only writes ahead of the write position; these bytes are behind it.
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

    /// Queues one byte for transmission if the transmitter has room; returns whether it
    /// was taken. Bytes are dropped by the caller while TX is disconnected.
    pub fn try_write(&mut self, byte: u8) -> bool {
        let uart = pac::USART4;
        if !uart.statr().read().txe() {
            return false;
        }
        uart.datar().write_value(Datar(u32::from(byte)));
        true
    }
}
