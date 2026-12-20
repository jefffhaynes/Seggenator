//! USB probes: listing and opening CMSIS-DAP probes.

use dbg_core::discovery::{self, UsbDevice};

use crate::error::{Error, Result};
use crate::types::{ProbeDescriptor, ProbeId, ProbeKind};
use crate::worker::BoxProbe;

/// Short prefix for probe ids, by product.
fn prefix(device: &UsbDevice) -> &'static str {
    let product = device.product.as_deref().unwrap_or("");
    match (device.vendor_id, device.product_id) {
        _ if product.contains("probe-hs") => "hs",
        _ if product.contains("probe-lite") => "lite",
        (0x2E8A, 0x000C) => "rpi",
        (0x0D28, 0x0204) => "daplink",
        _ => "dap",
    }
}

/// The stable id of a USB probe: a product prefix and the serial number, or the USB
/// location when the probe has no serial number.
pub(crate) fn probe_id(device: &UsbDevice) -> ProbeId {
    let tail = match &device.serial_number {
        Some(serial) if !serial.is_empty() => serial.clone(),
        _ => format!("at-{}", device.location),
    };
    ProbeId(format!("{}-{}", prefix(device), tail))
}

/// CMSIS-DAP probes on USB. Probes of other kinds (J-Link, ST-LINK) are not listed: the
/// engine has no driver for them yet.
pub(crate) fn list_probes() -> Result<Vec<ProbeDescriptor>> {
    let devices = discovery::list_usb_devices()?;
    Ok(devices
        .iter()
        .filter(|d| d.is_debug_probe() && is_cmsis_dap(d))
        .map(|d| ProbeDescriptor {
            id: probe_id(d),
            name: d
                .product
                .clone()
                .or_else(|| d.known.map(|k| k.name.to_owned()))
                .unwrap_or_else(|| "CMSIS-DAP probe".into()),
            kind: ProbeKind::CmsisDap,
            vendor_id: Some(d.vendor_id),
            product_id: Some(d.product_id),
            serial_number: d.serial_number.clone(),
            location: Some(d.location.clone()),
            session: None,
        })
        .collect())
}

fn is_cmsis_dap(device: &UsbDevice) -> bool {
    device
        .product
        .as_deref()
        .is_some_and(|p| p.contains("CMSIS-DAP"))
        || device.known.is_some_and(|k| k.name.contains("CMSIS-DAP"))
}

/// Opens a CMSIS-DAP probe.
pub(crate) fn open(descriptor: &ProbeDescriptor) -> Result<BoxProbe> {
    Err(Error::Unsupported(format!(
        "opening USB probe `{}`: the CMSIS-DAP transport is not merged yet",
        descriptor.id
    )))
}
