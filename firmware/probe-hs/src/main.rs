//! Firmware for probe-hs, a CMSIS-DAP and native-protocol debug probe on the WCH
//! CH32V305GBU6.
//!
//! Tasks, all on one executor:
//!
//! * `usb_task` runs the USB device (see [`usb`]).
//! * `dap_task` answers CMSIS-DAP commands; `native_task` answers `dseg-proto` frames. Both
//!   drive the target through the same [`probe::Probe`], behind one mutex, so commands from
//!   the two interfaces never interleave mid-transfer.
//! * `trace_task` streams captured SWO to the CMSIS-DAP trace endpoint.
//! * `vcom_rx_task` and `vcom_tx_task` bridge the CDC-ACM interface and UART4.
//! * `power_task` drops target power if VTREF sags.
//! * `detach_task` restarts into the bootloader when the host asks over USB DFU.
//!
//! The application is linked to start after the bootloader (see [`handoff`]); flash the
//! bootloader first.

#![no_std]
#![no_main]

mod board;
mod clocks;
mod dap;
mod gpio;
mod handoff;
mod jtag;
mod native;
mod power;
mod probe;
mod swd;
mod swo;
mod usb;
mod vcom;

use core::cell::RefCell;
use core::sync::atomic::Ordering;

use ch32_hal as hal;
use embassy_executor::Spawner;
use embassy_sync::blocking_mutex::Mutex as BlockingMutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::mutex::Mutex;
use embassy_time::{Duration, Timer};
use embassy_usb::UsbDevice;
use embassy_usb::class::cdc_acm::device::{Receiver as CdcReceiver, Sender as CdcSender};
use embassy_usb::class::vendor::device::VendorClass;
use embassy_usb::driver::{Endpoint as _, EndpointIn as _, EndpointOut as _};
use hal::{bind_interrupts, peripherals, usbhs};

use crate::dap::{After, Dap, SwoTransport};
use crate::native::FrameBuffer;
use crate::probe::Probe;
use crate::swo::Swo;
use crate::usb::{EpIn, EpOut, UsbDriver};
use crate::vcom::Vcom;

bind_interrupts!(struct Irqs {
    USBHS => usbhs::InterruptHandler<peripherals::USBHS>;
    USBHS_WKUP => usbhs::WakeupInterruptHandler<peripherals::USBHS>;
});

/// A panic resets the probe rather than halting it. Halted, the probe would keep driving
/// the debug pins and target power as they were and drop off USB until it was unplugged.
/// While the MCU is in reset the board's pull resistors hold the target side safe (nothing
/// driven, target power off), and the probe comes back up and enumerates again.
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    handoff::system_reset()
}

/// The debug session and the CMSIS-DAP state that goes with it.
struct Debug {
    probe: Probe,
    swo: Swo,
    dap: Dap,
}

static DEBUG: Mutex<CriticalSectionRawMutex, Debug> = Mutex::new(Debug {
    probe: Probe::new(),
    swo: Swo::new(),
    dap: Dap::new(),
});

static VCOM: BlockingMutex<CriticalSectionRawMutex, RefCell<Vcom>> =
    BlockingMutex::new(RefCell::new(Vcom::new()));

#[embassy_executor::main(entry = "qingke_rt::entry")]
async fn main(spawner: Spawner) {
    let p = hal::init(clocks::config());
    board::init_safe_state();
    power::init();

    let driver = UsbDriver::new(p.USBHS, Irqs, p.PB7, p.PB6, usb::buffers());
    let parts = usb::build(driver);
    let (cdc_tx, cdc_rx) = parts.cdc.split();
    let usb::DapEndpoints { out, inp, trace } = parts.dap;

    VCOM.lock(|v| v.borrow_mut().start(115_200));

    spawner.spawn(usb_task(parts.device).unwrap());
    spawner.spawn(dap_task(out, inp).unwrap());
    spawner.spawn(trace_task(trace).unwrap());
    spawner.spawn(native_task(parts.native).unwrap());
    spawner.spawn(vcom_rx_task(cdc_tx).unwrap());
    spawner.spawn(vcom_tx_task(cdc_rx).unwrap());
    spawner.spawn(power_task().unwrap());
    spawner.spawn(detach_task().unwrap());
}

/// Restarts into the bootloader, once the reply to the request has had time to leave.
async fn enter_bootloader() -> ! {
    Timer::after(Duration::from_millis(20)).await;
    handoff::request_bootloader();
    handoff::system_reset()
}

#[embassy_executor::task]
async fn usb_task(mut device: UsbDevice<'static, UsbDriver>) -> ! {
    device.run().await
}

#[embassy_executor::task]
async fn dap_task(mut out: EpOut, mut inp: EpIn) -> ! {
    let mut req = [0u8; dap::PACKET_SIZE];
    let mut resp = [0u8; dap::PACKET_SIZE];
    loop {
        out.wait_enabled().await;
        let Ok(n) = out.read(&mut req).await else {
            continue;
        };
        let (len, after) = {
            let mut debug = DEBUG.lock().await;
            let Debug { probe, swo, dap } = &mut *debug;
            dap.handle(probe, swo, &req[..n], &mut resp)
        };
        if len > 0 {
            let _ = inp.write(&resp[..len]).await;
        }
        if after == After::EnterBootloader {
            enter_bootloader().await;
        }
    }
}

#[embassy_executor::task]
async fn trace_task(mut trace: EpIn) -> ! {
    let mut buf = [0u8; 512];
    loop {
        Timer::after(Duration::from_millis(1)).await;
        let n = {
            let mut debug = DEBUG.lock().await;
            if debug.dap.swo_transport != SwoTransport::Endpoint || !debug.swo.running() {
                continue;
            }
            debug.swo.read(&mut buf)
        };
        if n > 0 {
            let _ = trace.write(&buf[..n]).await;
        }
    }
}

#[embassy_executor::task]
async fn native_task(mut class: VendorClass<'static, UsbDriver>) -> ! {
    let mut packet = [0u8; 512];
    let mut frames = FrameBuffer::new();
    let mut resp = [0u8; native::MAX_FRAME_LEN];
    loop {
        class.wait_connection().await;
        let Ok(n) = class.read_packet(&mut packet).await else {
            continue;
        };
        let Some(frame) = frames.push(&packet[..n]) else {
            continue;
        };
        let len = {
            let mut debug = DEBUG.lock().await;
            native::handle(&mut debug.probe, frame, &mut resp)
        };
        if len > 0 {
            let _ = class.write_transfer(&resp[..len], true).await;
        }
    }
}

#[embassy_executor::task]
async fn vcom_rx_task(mut tx: CdcSender<'static, UsbDriver>) -> ! {
    let mut buf = [0u8; 512];
    let mut baud = 0;
    loop {
        tx.wait_connection().await;
        Timer::after(Duration::from_micros(500)).await;
        let rate = tx.line_coding().data_rate();
        let n = VCOM.lock(|v| {
            let mut v = v.borrow_mut();
            if rate != baud && rate != 0 {
                v.set_baud(rate);
            }
            v.read(&mut buf)
        });
        baud = rate;
        if n > 0 {
            let _ = tx.write_packet(&buf[..n]).await;
        }
    }
}

#[embassy_executor::task]
async fn vcom_tx_task(mut rx: CdcReceiver<'static, UsbDriver>) -> ! {
    let mut buf = [0u8; 512];
    loop {
        rx.wait_connection().await;
        let Ok(n) = rx.read_packet(&mut buf).await else {
            continue;
        };
        // TX shares TDI: only during an SWD session (see `vcom`). Sessions may have ended
        // and started since the last packet, so the pin is set for every one.
        let allowed = probe::VCOM_TX_ALLOWED.load(Ordering::Relaxed);
        VCOM.lock(|v| v.borrow().set_tx_enabled(allowed));
        if !allowed {
            continue;
        }
        for &byte in &buf[..n] {
            while !VCOM.lock(|v| v.borrow_mut().try_write(byte)) {
                embassy_futures::yield_now().await;
            }
        }
    }
}

#[embassy_executor::task]
async fn power_task() -> ! {
    power::monitor().await
}

#[embassy_executor::task]
async fn detach_task() -> ! {
    usb::DETACH.wait().await;
    enter_bootloader().await
}
