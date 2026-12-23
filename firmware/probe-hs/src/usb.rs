//! The USB device: a high-speed composite of four functions.
//!
//! | Function | Interface | Endpoints | Host driver |
//! |---|---|---|---|
//! | CMSIS-DAP v2 | vendor, string "CMSIS-DAP v2 Interface" | bulk OUT, bulk IN, trace bulk IN | WinUSB (MS OS 2.0 descriptors), libusb elsewhere |
//! | native protocol (`dseg-proto`) | vendor, string "probe-hs native" | bulk OUT, bulk IN | WinUSB, libusb |
//! | VCOM | CDC-ACM | interrupt IN, bulk OUT, bulk IN | the OS's serial driver |
//! | DFU runtime | DFU | none | WinUSB, libusb; dfu-util uses it (detach, then the bootloader takes over) |
//!
//! Windows binds WinUSB to a vendor or DFU interface by itself only if the interface has a
//! function subset in the Microsoft OS 2.0 descriptors that says so (see [`bind_winusb`]).
//! Without one it is left with no driver until somebody assigns one by hand.
//!
//! The product string contains "CMSIS-DAP", which is how debuggers recognise a CMSIS-DAP
//! probe whatever its IDs.
//!
//! The USB IDs are pid.codes' test IDs and must be replaced by an allocated pair before
//! boards leave the lab.

use ch32_hal::peripherals::USBHS;
use ch32_hal::usb::EndpointDataBuffer512;
use ch32_hal::usbhs::Driver;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_usb::class::cdc_acm::device::{CdcAcmClass, Config as CdcConfig, State as CdcState};
use embassy_usb::class::dfu::device::app_mode::{self, DfuState};
use embassy_usb::class::dfu::device::consts::DfuAttributes;
use embassy_usb::class::vendor::device::{
    Config as VendorConfig, State as VendorState, VendorClass,
};
use embassy_usb::msos::{self, windows_version};
use embassy_usb::types::{InterfaceNumber, StringIndex};
use embassy_usb::{
    Builder, EndpointOptions, FunctionBuilder, Handler, InterfaceHandler, UsbDevice, UsbDeviceSpeed,
};
use static_cell::StaticCell;

/// Buffers the driver needs: EP0, three for CMSIS-DAP, two for the native interface and
/// three for the CDC-ACM interface.
pub const NR_EP: usize = 9;

/// The USB driver type.
pub type UsbDriver = Driver<'static, USBHS, NR_EP, 512>;
/// An IN endpoint.
pub type EpIn = <UsbDriver as embassy_usb::driver::Driver<'static>>::EndpointIn;
/// An OUT endpoint.
pub type EpOut = <UsbDriver as embassy_usb::driver::Driver<'static>>::EndpointOut;

/// pid.codes' vendor ID for open hardware.
pub const VID: u16 = 0x1209;
/// A pid.codes test product ID, which anyone may use in private testing but which is not
/// unique: boards that leave the lab need an allocated one. The bootloader enumerates as
/// `0x0002`, so that a host keeps separate driver bindings for the two.
pub const PID: u16 = 0x0001;
/// Manufacturer string.
pub const MANUFACTURER: &str = "dseg";
/// Product string; must contain "CMSIS-DAP".
pub const PRODUCT: &str = "probe-hs CMSIS-DAP";

/// Device interface GUID of the native interface, for WinUSB.
const NATIVE_GUIDS: &[&str] = &["{08A3586E-F67E-4DD1-9BC9-AB93C4D19E3B}"];
/// The CMSIS-DAP v2 interface GUID every CMSIS-DAP v2 probe uses.
const CMSIS_DAP_GUIDS: &[&str] = &["{CDB3B5AD-293B-4663-AA36-1AAE46463776}"];
/// Device interface GUID of the DFU runtime interface, for WinUSB.
const DFU_GUIDS: &[&str] = &["{DDD52C07-B783-4D0B-A932-54C201E8D48B}"];

/// Class, subclass and protocol of a DFU interface in runtime mode.
const DFU_RUNTIME: (u8, u8, u8) = (0xFE, 0x01, 0x01);
/// Descriptor type of the DFU functional descriptor.
const DFU_FUNCTIONAL: u8 = 0x21;
/// How long the probe waits for a bus reset after a detach. It detaches by itself, so this
/// only has to be a sensible value to report.
const DFU_DETACH_TIMEOUT_MS: u16 = 1000;

static SERIAL: StaticCell<[u8; 24]> = StaticCell::new();
static mut SERIAL_STR: &str = "";

/// The serial number string: the chip's 96-bit unique ID in hex.
pub fn serial_number() -> &'static str {
    // SAFETY: written once in `build` before any reader runs.
    unsafe { *core::ptr::addr_of!(SERIAL_STR) }
}

fn init_serial() {
    // ESIG_UNIID1..3, the factory-programmed unique ID.
    const UID: *const u32 = 0x1FFF_F7E8 as *const u32;
    let buf = SERIAL.init([0; 24]);
    for i in 0..3 {
        // SAFETY: the ID registers are always readable.
        let word = unsafe { UID.add(i).read_volatile() };
        for j in 0..8 {
            let nibble = (word >> (28 - 4 * j)) & 0xF;
            buf[i * 8 + j] = b"0123456789ABCDEF"[nibble as usize];
        }
    }
    let s = core::str::from_utf8(buf).unwrap_or("0");
    // SAFETY: runs once, before the USB stack or any task reads the string.
    unsafe { *core::ptr::addr_of_mut!(SERIAL_STR) = s };
}

/// The CMSIS-DAP v2 interface's endpoints, kept separate so that commands and the SWO
/// trace stream can be served without one blocking the other.
pub struct DapEndpoints {
    /// Commands from the host.
    pub out: EpOut,
    /// Responses to the host.
    pub inp: EpIn,
    /// SWO trace stream.
    pub trace: EpIn,
}

struct DapControl {
    iface: InterfaceNumber,
    string: StringIndex,
}

impl Handler for DapControl {
    fn get_string(&mut self, index: StringIndex, _lang_id: u16) -> Option<&str> {
        (index == self.string).then_some("CMSIS-DAP v2 Interface")
    }
}

impl InterfaceHandler for DapControl {
    fn owns(&self, iface: InterfaceNumber) -> bool {
        iface == self.iface
    }
}

/// Signalled when the host asks for a DFU detach. `detach_task` then restarts the probe into
/// the bootloader, after a pause that lets the request's status stage reach the host.
pub static DETACH: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// Passes a DFU detach on to `detach_task`.
pub struct DetachHandler;

impl app_mode::Handler for DetachHandler {
    fn enter_dfu(&mut self) {
        DETACH.signal(());
    }
}

/// Has Windows bind its own WinUSB driver to `function`, with no driver install, and register
/// `guids` for it, which is how libusb and nusb find the interface.
fn bind_winusb(function: &mut FunctionBuilder<'_, 'static, UsbDriver>, guids: &[&str]) {
    function.msos_feature(msos::CompatibleIdFeatureDescriptor::new("WINUSB", ""));
    function.msos_feature(msos::RegistryPropertyFeatureDescriptor::new(
        "DeviceInterfaceGUIDs",
        msos::PropertyData::RegMultiSz(guids),
    ));
}

/// Everything `build` hands out.
pub struct Parts {
    /// The device; run it in its own task.
    pub device: UsbDevice<'static, UsbDriver>,
    /// CMSIS-DAP v2 endpoints.
    pub dap: DapEndpoints,
    /// The native protocol's interface.
    pub native: VendorClass<'static, UsbDriver>,
    /// The VCOM interface.
    pub cdc: CdcAcmClass<'static, UsbDriver>,
}

/// Builds the composite device on `driver`.
pub fn build(driver: UsbDriver) -> Parts {
    init_serial();

    let mut config = embassy_usb::Config::new(VID, PID);
    config.manufacturer = Some(MANUFACTURER);
    config.product = Some(PRODUCT);
    config.serial_number = Some(serial_number());
    config.max_speed = UsbDeviceSpeed::High;
    config.max_power = 100;
    config.max_packet_size_0 = 64;
    // Interface association descriptors, so Windows binds the CDC pair as one function.
    config.composite_with_iads = true;
    config.device_class = 0xEF;
    config.device_sub_class = 0x02;
    config.device_protocol = 0x01;

    static CONFIG_DESC: StaticCell<[u8; 512]> = StaticCell::new();
    static BOS_DESC: StaticCell<[u8; 256]> = StaticCell::new();
    // 18 bytes of headers and 160 for each WinUSB interface. Building the device panics if
    // they don't fit.
    static MSOS_DESC: StaticCell<[u8; 512]> = StaticCell::new();
    static CONTROL_BUF: StaticCell<[u8; 128]> = StaticCell::new();
    let mut builder = Builder::new(
        driver,
        config,
        CONFIG_DESC.init([0; 512]),
        BOS_DESC.init([0; 256]),
        MSOS_DESC.init([0; 512]),
        CONTROL_BUF.init([0; 128]),
    );
    builder.msos_descriptor(windows_version::WIN8_1, 0x20);

    // CMSIS-DAP v2: one vendor interface, OUT then IN then the trace IN, as the
    // specification orders them.
    let dap = {
        let string = builder.string();
        let mut function = builder.function(0xFF, 0, 0);
        bind_winusb(&mut function, CMSIS_DAP_GUIDS);
        let mut interface = function.interface();
        let iface = interface.interface_number();
        let mut alt = interface.alt_setting(0xFF, 0, 0, Some(string));
        let out = alt.endpoint_bulk_out(None, EndpointOptions::new());
        let inp = alt.endpoint_bulk_in(None, EndpointOptions::new());
        let trace = alt.endpoint_bulk_in(None, EndpointOptions::new());
        drop(function);
        static DAP_CONTROL: StaticCell<DapControl> = StaticCell::new();
        builder.interface_handler(DAP_CONTROL.init(DapControl { iface, string }));
        DapEndpoints { out, inp, trace }
    };

    static NATIVE_STATE: StaticCell<VendorState<'static>> = StaticCell::new();
    let native = VendorClass::new(
        &mut builder,
        NATIVE_STATE.init(VendorState::new()),
        VendorConfig::new()
            .with_interface_name("probe-hs native")
            .with_winusb(NATIVE_GUIDS),
    );

    static CDC_STATE: StaticCell<CdcState<'static>> = StaticCell::new();
    let cdc = CdcAcmClass::new(
        &mut builder,
        CDC_STATE.init(CdcState::new()),
        CdcConfig::new(),
    );

    // DFU runtime. WILL_DETACH, because the alternative is that the host resets the bus after
    // DFU_DETACH, and libusb can't do that through WinUSB: its reset call reports success and
    // the probe would wait for a reset that never comes.
    //
    // The descriptors are written here rather than by `app_mode::usb_dfu` because that gives
    // the interface association descriptor class 0, which USB doesn't allow there. Windows
    // reads that descriptor to set the function up.
    let attributes = DfuAttributes::CAN_DOWNLOAD | DfuAttributes::WILL_DETACH;
    {
        let (class, subclass, protocol) = DFU_RUNTIME;
        let [timeout_low, timeout_high] = DFU_DETACH_TIMEOUT_MS.to_le_bytes();
        let mut function = builder.function(class, subclass, protocol);
        bind_winusb(&mut function, DFU_GUIDS);
        let mut interface = function.interface();
        let mut alt = interface.alt_setting(class, subclass, protocol, None);
        alt.descriptor(
            DFU_FUNCTIONAL,
            &[
                attributes.bits(),
                timeout_low,
                timeout_high,
                // Transfer size 64, which nothing uses in runtime mode; DFU version 1.1.
                0x40,
                0x00,
                0x10,
                0x01,
            ],
        );
    }
    static DFU_STATE: StaticCell<DfuState<DetachHandler>> = StaticCell::new();
    builder.handler(DFU_STATE.init(DfuState::new(
        DetachHandler,
        attributes,
        embassy_time::Duration::from_millis(DFU_DETACH_TIMEOUT_MS.into()),
    )));

    Parts {
        device: builder.build(),
        dap,
        native,
        cdc,
    }
}

/// Allocates the driver's endpoint buffers.
pub fn buffers() -> &'static mut [EndpointDataBuffer512; NR_EP] {
    static BUFFERS: StaticCell<[EndpointDataBuffer512; NR_EP]> = StaticCell::new();
    BUFFERS.init(core::array::from_fn(|_| EndpointDataBuffer512::default()))
}
