//! USB device discovery.
//!
//! [`list_usb_devices`] enumerates every USB device the operating system reports, and
//! [`identify`] recognises debug probes and related lab hardware by vendor and product ID
//! (and, for CMSIS-DAP probes, by product string).

use crate::{Error, Result};

/// What a recognised device is used for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DeviceKind {
    /// A debug probe (SWD/JTAG).
    DebugProbe,
    /// A logic analyzer.
    LogicAnalyzer,
    /// A USB-to-serial or USB-to-MPSSE bridge.
    SerialAdapter,
}

impl DeviceKind {
    /// Short lowercase name.
    pub fn as_str(self) -> &'static str {
        match self {
            DeviceKind::DebugProbe => "debug-probe",
            DeviceKind::LogicAnalyzer => "logic-analyzer",
            DeviceKind::SerialAdapter => "serial-adapter",
        }
    }
}

/// A device recognised by [`identify`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct KnownDevice {
    /// Human-readable device family.
    pub name: &'static str,
    /// What it is used for.
    pub kind: DeviceKind,
}

struct Rule {
    vendor_id: u16,
    /// `None` matches every product of the vendor.
    product_id: Option<u16>,
    device: KnownDevice,
}

const fn rule(
    vendor_id: u16,
    product_id: Option<u16>,
    name: &'static str,
    kind: DeviceKind,
) -> Rule {
    Rule {
        vendor_id,
        product_id,
        device: KnownDevice { name, kind },
    }
}

use DeviceKind::{DebugProbe, LogicAnalyzer, SerialAdapter};

const RULES: &[Rule] = &[
    rule(0x1366, None, "SEGGER J-Link", DebugProbe),
    rule(0x0483, Some(0x3748), "ST-LINK/V2", DebugProbe),
    rule(0x0483, Some(0x374B), "ST-LINK/V2-1", DebugProbe),
    rule(0x0483, Some(0x3752), "ST-LINK/V2-1", DebugProbe),
    rule(0x0483, Some(0x374E), "STLINK-V3", DebugProbe),
    rule(0x0483, Some(0x374F), "STLINK-V3", DebugProbe),
    rule(0x0483, Some(0x3753), "STLINK-V3", DebugProbe),
    rule(0x0483, Some(0x3754), "STLINK-V3", DebugProbe),
    rule(0x0483, Some(0x3757), "STLINK-V3PWR", DebugProbe),
    rule(
        0x2E8A,
        Some(0x000C),
        "Raspberry Pi Debug Probe (CMSIS-DAP)",
        DebugProbe,
    ),
    rule(0x0D28, Some(0x0204), "Arm DAPLink (CMSIS-DAP)", DebugProbe),
    rule(0x1D50, Some(0x6018), "Black Magic Probe", DebugProbe),
    rule(0x21A9, None, "Saleae logic analyzer", LogicAnalyzer),
    rule(0x0403, Some(0x6001), "FTDI FT232R", SerialAdapter),
    rule(0x0403, Some(0x6010), "FTDI FT2232", SerialAdapter),
    rule(0x0403, Some(0x6011), "FTDI FT4232", SerialAdapter),
    rule(0x0403, Some(0x6014), "FTDI FT232H", SerialAdapter),
    rule(0x0403, Some(0x6015), "FTDI FT-X", SerialAdapter),
    rule(0x10C4, Some(0xEA60), "Silicon Labs CP210x", SerialAdapter),
    rule(0x1A86, Some(0x7523), "WCH CH340", SerialAdapter),
];

/// Recognises a device by its IDs, or by a product string naming CMSIS-DAP.
pub fn identify(vendor_id: u16, product_id: u16, product: Option<&str>) -> Option<KnownDevice> {
    let by_id = RULES
        .iter()
        .find(|r| r.vendor_id == vendor_id && r.product_id.is_none_or(|pid| pid == product_id));
    if let Some(r) = by_id {
        return Some(r.device);
    }
    // CMSIS-DAP requires the string "CMSIS-DAP" in the product name, whatever the vendor.
    product
        .filter(|p| p.contains("CMSIS-DAP"))
        .map(|_| KnownDevice {
            name: "CMSIS-DAP probe",
            kind: DebugProbe,
        })
}

/// A USB device as reported by the operating system.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsbDevice {
    /// Vendor ID.
    pub vendor_id: u16,
    /// Product ID.
    pub product_id: u16,
    /// Manufacturer string, if the device or its driver reports one.
    pub manufacturer: Option<String>,
    /// Product string, if the device reports one.
    pub product: Option<String>,
    /// Serial number string, if the device reports one.
    pub serial_number: Option<String>,
    /// Bus number and port path, such as `1-8` or `2-1.4`. Buses are numbered from 1 in the
    /// order of the operating system's bus IDs; a device with no port path shows the bus
    /// number alone.
    pub location: String,
    /// What the device was recognised as, if anything.
    pub known: Option<KnownDevice>,
}

impl UsbDevice {
    /// Whether the device was recognised as a debug probe.
    pub fn is_debug_probe(&self) -> bool {
        self.known.is_some_and(|k| k.kind == DeviceKind::DebugProbe)
    }
}

/// Lists every USB device the operating system reports, recognised devices first.
///
/// A Linux host without a USB subsystem (no `/sys/bus/usb`, as in many containers) has no
/// devices, so the list is empty rather than an error.
pub fn list_usb_devices() -> Result<Vec<UsbDevice>> {
    use nusb::MaybeFuture;

    if cfg!(target_os = "linux") && !std::path::Path::new("/sys/bus/usb").exists() {
        return Ok(Vec::new());
    }

    let devices: Vec<nusb::DeviceInfo> = nusb::list_devices()
        .wait()
        .map_err(|e| Error::Usb(e.to_string()))?
        .collect();
    // Bus IDs are long, platform-specific strings (a host controller location path on
    // Windows), so locations number the buses 1, 2, ... in sorted bus-ID order.
    let mut buses: Vec<&str> = devices.iter().map(|d| d.bus_id()).collect();
    buses.sort_unstable();
    buses.dedup();
    let mut list: Vec<UsbDevice> = devices
        .iter()
        .map(|info| {
            let product = info.product_string().map(str::to_owned);
            let bus = buses.binary_search(&info.bus_id()).map_or(0, |i| i + 1);
            let ports: Vec<String> = info.port_chain().iter().map(u8::to_string).collect();
            let location = if ports.is_empty() {
                bus.to_string()
            } else {
                format!("{bus}-{}", ports.join("."))
            };
            UsbDevice {
                vendor_id: info.vendor_id(),
                product_id: info.product_id(),
                manufacturer: info.manufacturer_string().map(str::to_owned),
                known: identify(info.vendor_id(), info.product_id(), product.as_deref()),
                product,
                serial_number: info.serial_number().map(str::to_owned),
                location,
            }
        })
        .collect();
    list.sort_by_key(|d| {
        (
            d.known.is_none(),
            d.vendor_id,
            d.product_id,
            d.location.clone(),
        )
    });
    Ok(list)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_ids_are_recognised() {
        let jlink = identify(0x1366, 0x1020, Some("J-Link")).unwrap();
        assert_eq!(jlink.name, "SEGGER J-Link");
        assert_eq!(jlink.kind, DeviceKind::DebugProbe);
        assert_eq!(identify(0x0483, 0x3754, None).unwrap().name, "STLINK-V3");
        assert_eq!(
            identify(0x21A9, 0x1005, None).unwrap().kind,
            DeviceKind::LogicAnalyzer
        );
        assert_eq!(
            identify(0x0483, 0x5740, None),
            None,
            "other ST devices are not probes"
        );
        assert_eq!(identify(0x046D, 0xC52B, Some("USB Receiver")), None);
    }

    #[test]
    fn cmsis_dap_is_recognised_by_name() {
        let probe = identify(0xC251, 0xF001, Some("Example CMSIS-DAP v2")).unwrap();
        assert_eq!(probe.kind, DeviceKind::DebugProbe);
    }
}
