//! USB DFU bootloader for probe-hs.
//!
//! Lives in the first [`handoff::BOOT_SIZE`] bytes of flash and decides at every reset
//! whether to start the application or to stay and accept a new one over USB DFU (so
//! `dfu-util -D probe-hs.bin` works with no button and no debugger). It stays when:
//!
//! * the application asked for it before resetting (see [`handoff`]),
//! * the BOOT button (PC3) is held, or
//! * the application area doesn't start with a jump instruction (erased or corrupt).
//!
//! Otherwise it jumps to the application before touching any clock or peripheral, so the
//! application starts from the same state as after a reset.
//!
//! In DFU mode the core runs at 96 MHz rather than 144: flash programming needs the
//! flash access clock (HCLK / 2) at or below 60 MHz, and USB high speed allows 48, 96 or
//! 144 MHz.

#![no_std]
#![no_main]

#[allow(dead_code)]
#[path = "../../probe-hs/src/board.rs"]
mod board;
mod flash;
#[allow(dead_code)]
#[path = "../../probe-hs/src/gpio.rs"]
mod gpio;
#[path = "../../probe-hs/src/handoff.rs"]
mod handoff;

use ch32_hal as hal;
use embassy_executor::Spawner;
use embassy_usb::class::dfu::device::consts::{DfuAttributes, Status};
use embassy_usb::class::dfu::device::dfu_mode::{self, DfuState};
use embassy_usb::msos::{self, windows_version};
use embassy_usb::{Builder, UsbDevice, UsbDeviceSpeed};
use hal::rcc::{
    AHBPrescaler, APBPrescaler, HsPll, HsPllPrescaler, HsPllSource, Hse, HseMode, LsConfig, Pll,
    PllMul, PllPreDiv, PllSource, Sysclk,
};
use hal::time::Hertz;

/// pid.codes' vendor ID for open hardware.
const VID: u16 = 0x1209;
/// A pid.codes test product ID, which anyone may use in private testing but which is not
/// unique: boards that leave the lab need an allocated one. It differs from the
/// application's (`0x0001`), so that a host keeps separate driver bindings for the two.
const PID: u16 = 0x0002;

/// Device interface GUID of the bootloader, for WinUSB. libusb finds the device by it.
const DFU_GUIDS: &[&str] = &["{9FD7E0D7-91D8-4CBE-BBD3-B4A642DA2B0B}"];
use hal::usb::EndpointDataBuffer512;
use hal::usbhs::Driver;
use hal::{bind_interrupts, pac, peripherals, usbhs};
use static_cell::StaticCell;

bind_interrupts!(struct Irqs {
    USBHS => usbhs::InterruptHandler<peripherals::USBHS>;
    USBHS_WKUP => usbhs::WakeupInterruptHandler<peripherals::USBHS>;
});

/// A panic resets the chip rather than halting it, so the bootloader starts over and
/// enumerates again instead of sitting dead on USB. An interrupted download leaves the
/// application invalid (see [`Writer`]), so the reset comes back to the bootloader.
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    handoff::system_reset()
}

type UsbDriver = Driver<'static, peripherals::USBHS, 1, 512>;

/// DFU block size: one flash page, so each block is one erase and one program.
const BLOCK: usize = flash::PAGE_SIZE;

/// Whether the application area starts with a `jal` (the `j handle_reset` that
/// qingke-rt puts at the start of every image).
fn app_valid() -> bool {
    // SAFETY: flash is always readable.
    let first = unsafe { (handoff::APP_ORIGIN as *const u32).read_volatile() };
    first != handoff::ERASED_WORD && first & 0x7F == 0x6F
}

/// Reads the BOOT button with only GPIOC's clock turned on.
fn button_held() -> bool {
    pac::RCC.apb2pcenr().modify(|w| w.set_iopcen(true));
    board::BOOT_BUTTON.set_mode(gpio::Mode::PullUp);
    // Let the pull-up charge the button's wiring.
    for _ in 0..10_000 {
        core::hint::spin_loop();
    }
    let held = board::boot_button_held();
    board::BOOT_BUTTON.set_mode(gpio::Mode::Floating);
    held
}

fn jump_to_app() -> ! {
    qingke::riscv::interrupt::disable();
    // SAFETY: `app_valid` checked that a program starts at APP_ORIGIN; it sets up its own
    // stack, trap vector and memory.
    unsafe {
        core::arch::asm!("jr {0}", in(reg) handoff::APP_ORIGIN, options(noreturn));
    }
}

/// 96 MHz from the 12 MHz crystal, USBHS PLL reference 4 MHz.
fn clock_config() -> hal::Config {
    hal::Config {
        rcc: hal::rcc::Config {
            hse: Some(Hse {
                freq: Hertz(12_000_000),
                mode: HseMode::Oscillator,
            }),
            sys: Sysclk::PLL,
            pll_src: PllSource::HSE,
            pll: Some(Pll {
                prediv: PllPreDiv::DIV1,
                mul: PllMul::MUL8,
            }),
            pllx: None,
            ahb_pre: AHBPrescaler::DIV1,
            apb1_pre: APBPrescaler::DIV1,
            apb2_pre: APBPrescaler::DIV1,
            ls: LsConfig::default_lsi(),
            hspll_src: HsPllSource::HSE,
            hspll: Some(HsPll {
                pre: HsPllPrescaler::DIV3,
            }),
        },
        ..Default::default()
    }
}

/// Writes the downloaded image page by page from [`handoff::APP_ORIGIN`].
///
/// The first page holds the jump instruction that [`app_valid`] looks for, so it is erased
/// when a download starts, kept in RAM while the rest arrives, and programmed only once
/// the whole image is in flash. A download that stops part way therefore leaves the
/// application invalid and the probe in the bootloader, rather than starting a partial
/// image.
struct Writer {
    page: [u8; BLOCK],
    fill: usize,
    next: u32,
    /// The image's first page, held back until the rest has been written.
    first: [u8; BLOCK],
    /// Whether `first` holds this download's first page.
    have_first: bool,
}

impl Writer {
    fn flush(&mut self) -> Result<(), Status> {
        if self.fill == 0 {
            return Ok(());
        }
        if self.next + BLOCK as u32 > handoff::APP_END {
            return Err(Status::ErrAddress);
        }
        self.page[self.fill..].fill(0xFF);
        if self.next == handoff::APP_ORIGIN {
            self.first = self.page;
            self.have_first = true;
        } else {
            flash::erase_and_program(self.next, &self.page).map_err(|_| Status::ErrProg)?;
        }
        self.next += BLOCK as u32;
        self.fill = 0;
        Ok(())
    }
}

impl dfu_mode::Handler for Writer {
    fn start(&mut self) -> Result<(), Status> {
        self.fill = 0;
        self.next = handoff::APP_ORIGIN;
        self.have_first = false;
        // Invalidate the old image first, so an interrupted download leaves the probe in
        // the bootloader rather than running half an application.
        flash::erase_page(handoff::APP_ORIGIN).map_err(|_| Status::ErrErase)
    }

    fn write(&mut self, data: &[u8]) -> Result<(), Status> {
        for &byte in data {
            self.page[self.fill] = byte;
            self.fill += 1;
            if self.fill == BLOCK {
                self.flush()?;
            }
        }
        Ok(())
    }

    fn finish(&mut self) -> Result<(), Status> {
        self.flush()?;
        if self.have_first {
            // Everything else is in flash; writing the first page makes the image valid.
            flash::erase_and_program(handoff::APP_ORIGIN, &self.first)
                .map_err(|_| Status::ErrProg)?;
            self.have_first = false;
        }
        Ok(())
    }

    fn system_reset(&mut self) {
        handoff::system_reset();
    }
}

#[embassy_executor::main(entry = "qingke_rt::entry")]
async fn main(spawner: Spawner) {
    let requested = handoff::take_request();
    if !requested && !button_held() && app_valid() {
        jump_to_app();
    }

    let p = hal::init(clock_config());
    board::init_safe_state();
    board::LED.set_high();

    static BUFFERS: StaticCell<[EndpointDataBuffer512; 1]> = StaticCell::new();
    let buffers = BUFFERS.init([EndpointDataBuffer512::default()]);
    let driver = Driver::new(p.USBHS, Irqs, p.PB7, p.PB6, buffers);

    let mut config = embassy_usb::Config::new(VID, PID);
    config.manufacturer = Some("dseg");
    config.product = Some("probe-hs bootloader");
    config.max_speed = UsbDeviceSpeed::High;
    config.max_power = 100;
    // One interface, so not a composite device: class 0 (given by the interface), as DFU 1.1
    // asks for in DFU mode, and no interface association descriptor.
    config.composite_with_iads = false;
    config.device_class = 0;
    config.device_sub_class = 0;
    config.device_protocol = 0;

    static CONFIG_DESC: StaticCell<[u8; 128]> = StaticCell::new();
    static BOS_DESC: StaticCell<[u8; 64]> = StaticCell::new();
    static MSOS_DESC: StaticCell<[u8; 192]> = StaticCell::new();
    static CONTROL_BUF: StaticCell<[u8; BLOCK]> = StaticCell::new();
    let mut builder = Builder::new(
        driver,
        config,
        CONFIG_DESC.init([0; 128]),
        BOS_DESC.init([0; 64]),
        MSOS_DESC.init([0; 192]),
        CONTROL_BUF.init([0; BLOCK]),
    );
    // Has Windows bind its own WinUSB driver, so dfu-util works with no driver install. These
    // apply to the whole device: Windows reads a function subset, as the application has for
    // each of its interfaces, only for a composite device.
    builder.msos_descriptor(windows_version::WIN8_1, 0x20);
    builder.msos_feature(msos::CompatibleIdFeatureDescriptor::new("WINUSB", ""));
    builder.msos_feature(msos::RegistryPropertyFeatureDescriptor::new(
        "DeviceInterfaceGUIDs",
        msos::PropertyData::RegMultiSz(DFU_GUIDS),
    ));

    static STATE: StaticCell<DfuState<Writer>> = StaticCell::new();
    let state = STATE.init(DfuState::new(
        Writer {
            page: [0; BLOCK],
            fill: 0,
            next: handoff::APP_ORIGIN,
            first: [0; BLOCK],
            have_first: false,
        },
        DfuAttributes::CAN_DOWNLOAD | DfuAttributes::MANIFESTATION_TOLERANT,
    ));
    dfu_mode::usb_dfu(&mut builder, state, BLOCK, |_| {});

    spawner.spawn(usb_task(builder.build()).unwrap());
}

#[embassy_executor::task]
async fn usb_task(mut device: UsbDevice<'static, UsbDriver>) -> ! {
    device.run().await
}
